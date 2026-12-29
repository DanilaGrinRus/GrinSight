//! The header chain from a starting point: real points and headers of both
//! networks, and chains mined in the test on the automated-testing network.
//! Run with `cargo test --features testkit`.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "../../../test-support/temp.rs"]
mod temp;
use temp::Temp;

use fly_chain_headers::chain::{DiscardedTail, HeaderChain, OpenError, Opened, Outcome, TailReason, FILE_NAME, MAX_BATCH, NEXT_FILE_NAME};
use fly_chain_headers::checkpoint::{self, CheckError};
use fly_chain_headers::peaks::{Peaks, PeaksError};
use fly_chain_headers::rules::{self, Reject};
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::origin::{Kind, Origin};
use fly_chain_headers::{baked_point, hash_bytes, read_header, write_header, Net};
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::pmmr::{self, ReadablePMMR, VecBackend, PMMR};
use grin_core::core::BlockHeader;
use grin_core::pow::Difficulty;
use serde_json::{json, Value};
use std::path::PathBuf;

const FAR: u64 = u64::MAX / 2;

impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        Temp::make("fly-headers", tag, None)
    }
    fn file(&self) -> PathBuf {
        self.0.join(FILE_NAME)
    }
}

fn without_base(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        map.remove("base");
    }
    value
}

fn point(name: &str) -> TestResult<Vec<u8>> {
    // Cross-compiled tests run beside their public fixtures on the emulator.
    let root = if cfg!(target_os = "android") { "." } else { env!("CARGO_MANIFEST_DIR") };
    std::fs::read(PathBuf::from(root).join("points").join(name)).checked()
}
fn next_headers(name: &str) -> TestResult<Vec<BlockHeader>> {
    Net::Main.enter();
    String::from_utf8(point(name)?)
        .checked()?
        .lines()
        .map(|line| {
            let (pairs, remainder) = line.as_bytes().as_chunks::<2>();
            assert!(remainder.is_empty(), "truncated fixture header digit");
            let raw = pairs.iter().map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).checked()?, 16).checked()
            }).collect::<TestResult<Vec<_>>>()?;
            read_header(&raw).checked()
        })
        .collect()
}

/// The peaks kept here are the peaks of the full range the Grin code
/// builds, for every size; and the proof of the last leaf gives them back.
#[test]
fn peaks_are_those_of_the_full_range() -> TestResult {
    Net::Automated.enter();
    let chain = TestChain::new();
    let mut leaves: Vec<BlockHeader> = Vec::new();
    for i in 0..300u64 {
        let mut h = (*chain.headers.get(1).checked()?).clone();
        h.pow.proof.nonces = (0..8).map(|k| i * 100 + k).collect();
        leaves.push(h);
    }
    let mut backend = VecBackend::<BlockHeader>::new();
    let mut mmr = PMMR::new(&mut backend);
    let mut peaks = Peaks::empty();
    assert_eq!(peaks.root(), mmr.root().checked()?);
    for (i, leaf) in leaves.iter().enumerate() {
        let n = i as u64 + 1;
        mmr.push(leaf).checked()?;
        peaks.append(leaf).checked()?;
        let root = mmr.root().checked()?;
        assert_eq!((peaks.leaves(), peaks.size()), (n, mmr.unpruned_size()), "{n} leaves");
        assert_eq!(peaks.root(), root, "{n} leaves");
        assert_eq!(peaks.hashes(), mmr.peaks().as_slice(), "{n} leaves");
        // the proof of the last leaf determines every peak
        let pos = pmmr::insertion_to_pmmr_index(i as u64);
        let proof = mmr.merkle_proof(pos).checked()?;
        proof.verify(root, leaf, pos).checked()?;
        assert_eq!(Peaks::from_last_leaf(n, leaf, &proof.path, root).checked()?, peaks, "{n} leaves");
        // and nothing else passes for it
        for k in 0..proof.path.len() {
            let mut path = proof.path.clone();
            (*path.get_mut(k).checked()?) = Hash::from_vec(&[u8::try_from(k).checked()?; 32]);
            assert_eq!(Peaks::from_last_leaf(n, leaf, &path, root), Err(PeaksError::Root));
        }
        if i > 0 {
            assert_eq!(Peaks::from_last_leaf(n, leaves.get(i - 1).checked()?, &proof.path, root), Err(PeaksError::Root), "another leaf");
            assert!(Peaks::from_last_leaf(n - 1, leaf, &proof.path, root).is_err(), "another size");
        }
        let mut long = proof.path.clone();
        long.push(root);
        assert_eq!(Peaks::from_last_leaf(n, leaf, &long, root), Err(PeaksError::Shape));
        if !proof.path.is_empty() {
            assert_eq!(Peaks::from_last_leaf(n, leaf, proof.path.get(1..).checked()?, root), Err(PeaksError::Shape));
        }
        assert_eq!(Peaks::from_parts(n, peaks.hashes().to_vec()).checked()?, peaks);
        assert_eq!(Peaks::from_parts(n + 1, peaks.hashes().to_vec()).is_ok(), (n + 1).count_ones() == n.count_ones());
    }
    assert_eq!(Peaks::from_last_leaf(0, leaves.get(0).checked()?, &[], peaks.root()), Err(PeaksError::Shape));
    Ok(())
}

/// K202: a leaf followed through a growing range has, at every size, the
/// Merkle proof the full range of the Grin code gives for it; the path is
/// taken up again from the peaks, and a path whose upper part is not what
/// the peaks give is refused.
#[test]
fn a_followed_leaf_has_the_proof_of_the_full_range() -> TestResult {
    use fly_chain_headers::peaks::Track;
    Net::Automated.enter();
    let chain = TestChain::new();
    let template = chain.headers.get(1).checked()?;
    let leaves: Vec<BlockHeader> = (0..160u64)
        .map(|i| {
            let mut h = template.clone();
            h.pow.proof.nonces = (0..8).map(|k| i * 100 + k).collect();
            h
        })
        .collect();
    for target in [0usize, 1, 2, 3, 6, 7, 8, 21, 63, 64, 100] {
        let mut backend = VecBackend::<BlockHeader>::new();
        let mut mmr = PMMR::new(&mut backend);
        let mut before = Peaks::empty();
        for leaf in leaves.get(..target).checked()? {
            mmr.push(leaf).checked()?;
            before.append(leaf).checked()?;
        }
        mmr.push(leaves.get(target).checked()?).checked()?;
        let mut track = Track::begin(&before, leaves.get(target).checked()?).checked()?;
        let pos = pmmr::insertion_to_pmmr_index(target as u64);
        for n in target + 1..=leaves.len() {
            let root = mmr.root().checked()?;
            assert_eq!(track.peaks().root(), root, "{target} in {n}");
            let path = track.path().checked()?;
            let full = mmr.merkle_proof(pos).checked()?;
            assert_eq!(path, full.path, "{target} in {n}");
            full.verify(root, leaves.get(target).checked()?, pos).checked()?;
            assert_eq!(Track::from_path(track.peaks(), target as u64, &path).checked()?, track, "{target} in {n}");
            if !path.is_empty() {
                let mut cut = path.clone();
                cut.pop();
                assert!(Track::from_path(track.peaks(), target as u64, &cut).is_err());
            }
            let mut long = path.clone();
            long.push(root);
            assert!(Track::from_path(track.peaks(), target as u64, &long).is_err());
            assert!(Track::from_path(track.peaks(), n as u64, &path).is_err(), "a leaf the range does not have");
            if let Some(next) = leaves.get(n) {
                mmr.push(next).checked()?;
                track.append(next).checked()?;
            }
        }
    }
    Ok(())
}

/// The points prepared from real nodes pass, on both networks, and the real
/// headers that follow them are accepted; a point is refused for another
/// network.
#[test]
fn real_points_and_real_headers() -> TestResult {
    let floonet = checkpoint::check(&point("floonet-3331315.json")?, Net::Test).checked()?;
    assert_eq!((floonet.height(), floonet.net, floonet.release_time), (3_331_315, Net::Test, 1_795_046_400));
    assert_eq!(floonet.peaks.leaves(), 3_331_316);
    assert_eq!(checkpoint::check(&point("floonet-3331315.json")?, Net::Main).err(), Some(CheckError::Network));
    assert_eq!(checkpoint::check(&point("mainnet-4113930.json")?, Net::Test).err(), Some(CheckError::Network));

    for height in [4_110_480u64, 4_111_200, 4_113_930] {
        let record = point(&format!("mainnet-{height}.json"))?;
        let start = checkpoint::check(&record, Net::Main).checked()?;
        assert_eq!(start.height(), height);
        let next = next_headers(&format!("mainnet-{height}.next"))?;
        assert_eq!(next.len(), 2);
        let t = Temp::new("real")?;
        let (mut chain, opened) = HeaderChain::open(&t.0, Net::Main, &record).checked()?;
        assert_eq!(opened, Opened { kept: 0, cut_bytes: 0, tail: None });
        assert_eq!(chain.tip().height, height);
        // the second without the first hangs in the air
        assert_eq!(chain.offer(next.get(1..).checked()?, FAR).checked()?.outcome, Outcome::Detached);
        let offered = chain.offer(&next, FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad, offered.held), (Outcome::Extended { added: 2 }, None, false));
        assert_eq!(chain.tip().hash, hash_bytes(next.get(1).checked()?));
        assert_eq!(chain.tip().total_work, (*next.get(1).checked()?).total_difficulty().to_num());
        drop(chain);
        let (chain, opened) = HeaderChain::open(&t.0, Net::Main, &record).checked()?;
        assert_eq!(opened, Opened { kept: 2, cut_bytes: 0, tail: None });
        assert_eq!(chain.tip().height, height + 2);
        assert_eq!(chain.header_at(height + 1).checked()?.checked()?.hash(), (*next.get(0).checked()?).hash());

        // a real header with one bit of its proof changed is no header
        let t = Temp::new("real-bad")?;
        let (mut chain, _) = HeaderChain::open(&t.0, Net::Main, &record).checked()?;
        let mut bent = (*next.get(0).checked()?).clone();
        (*bent.pow.proof.nonces.get_mut(5).checked()?) ^= 1;
        // its hash changed with the proof, so the one after it no longer names it
        let offered = chain.offer(&[bent], FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad), (Outcome::Nothing, Some(Reject::Pow)));
        // one whose claimed work is a little higher
        let mut greedy = (*next.get(0).checked()?).clone();
        greedy.pow.total_difficulty = greedy.pow.total_difficulty + Difficulty::from_num(1);
        let offered = chain.offer(&[greedy], FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad), (Outcome::Nothing, Some(Reject::Pow)), "the work is part of what the proof covers");
        assert_eq!(chain.tip().height, height);
    }
    Ok(())
}

/// The points compiled in pass the check of a record, and what the build
/// says about each is about that very header. A build that calls its point
/// a release point has to carry the two confirmations that make it one.
#[test]
fn the_points_compiled_in_are_what_the_build_says() -> TestResult {
    for net in [Net::Main, Net::Test] {
        let baked = baked_point(net).checked()?;
        let start = checkpoint::check(baked.record, net).checked()?;
        let origin = Origin::read(baked.origin).checked()?;
        assert!(origin.names(&start), "the origin is about another header");
        assert_eq!(origin.vouches_for(&start), origin.kind == Kind::Release, "a release point without its confirmations");
        // the other network's origin is about another header
        let other = baked_point(if net == Net::Main { Net::Test } else { Net::Main }).checked()?;
        assert!(!Origin::read(other.origin).checked()?.names(&start));
    }
    assert!(baked_point(Net::Automated).is_none());
    Ok(())
}

/// An origin vouches only for the header it names, only as a release
/// point, and only with two operators on two networks behind it.
#[test]
fn what_an_origin_vouches_for() -> TestResult {
    use fly_chain_headers::origin::Confirmed;
    let start = checkpoint::check(&point("mainnet-4113930.json")?, Net::Main).checked()?;
    let node = |group: &str, asn: u32| Confirmed {
        group: group.to_string(),
        host: format!("{}.example", group.to_lowercase()),
        asn,
    };
    let good = Origin::of(Kind::Release, &start, 1_795_000_000, "the maker's own node", vec![node("One", 1), node("Two", 2)]);
    assert!(good.names(&start) && good.vouches_for(&start));
    assert_eq!((good.network, good.height, good.made), (1, 4_113_930, 1_795_000_000));
    assert_eq!(good.hash, "0000626fab0beb4fa57bae98a16c7a27842e6af8c447a25030ce92cdad190ee1");
    // written and read back, it still does
    assert!(Origin::read(&good.write().checked()?).checked()?.vouches_for(&start));

    let development = Origin::of(Kind::Development, &start, 1, "a node", vec![node("One", 1), node("Two", 2)]);
    assert!(development.names(&start) && !development.vouches_for(&start), "a development point is vouched for by nobody");
    let alone = Origin::of(Kind::Release, &start, 1, "a node", vec![node("One", 1)]);
    assert!(!alone.vouches_for(&start));
    let one_network = Origin::of(Kind::Release, &start, 1, "a node", vec![node("One", 1), node("Two", 1)]);
    assert!(!one_network.vouches_for(&start));
    let one_operator = Origin::of(Kind::Release, &start, 1, "a node", vec![node("One", 1), node("One", 2)]);
    assert!(!one_operator.vouches_for(&start));

    // about another header: one above, another hash, another network
    for change in [0usize, 1, 2] {
        let mut other = good.clone();
        match change {
            0 => other.height += 1,
            1 => other.hash = other.hash.replace("626f", "626e"),
            _ => other.network = 2,
        }
        assert!(!other.names(&start) && !other.vouches_for(&start), "{change}");
    }
    // the origin of one real point says nothing about another
    let earlier = checkpoint::check(&point("mainnet-4111200.json")?, Net::Main).checked()?;
    assert!(!good.vouches_for(&earlier));
    Ok(())
}

/// A point made from the chain is the record the full range of the Grin
/// code gives for that header, at every height the chain can make one of;
/// and a chain started from it goes on as the first one did.
#[test]
fn a_point_is_written_from_the_chain() -> TestResult {
    let mut main = TestChain::new();
    main.mine(70, 60);
    let tip = main.tip().height;
    let t = Temp::new("write")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    assert_eq!(chain.tip().height, tip);
    // below: the two headers before the point, and what they were added
    // to, have to be in the chain; above: there is no such header
    for height in [0, 19, 20, 21, 22, tip + 1, u64::MAX] {
        assert_eq!(chain.record_at(height, 1_700_000_000).checked()?, None, "{height}");
    }
    for height in 23..=tip {
        let record = chain.record_at(height, 1_700_000_000).checked()?.checked()?;
        let written: Value = serde_json::from_slice(&record).checked()?;
        // K202: the point the chain began at (20) is followed into the record
        assert_eq!((*(*written.get("base").checked()?).get("height").checked()?), json!(20), "{height}");
        assert_eq!(without_base(written), main.record_value(height), "{height}");
        let start = checkpoint::check(&record, Net::Automated).checked()?;
        assert_eq!((start.height(), start.hash()), (height, hash_bytes(main.headers.get(usize::try_from(height).checked()?).checked()?)));
    }
    // the time is carried as given and changes nothing else
    let mut later = without_base(serde_json::from_slice(&chain.record_at(40, 7).checked()?.checked()?).checked()?);
    assert_eq!((*later.get("release_time").checked()?), json!(7));
    (*later.get_mut("release_time").checked()?) = json!(1_700_000_000u64);
    assert_eq!(later, main.record_value(40));

    // from the new point the same chain is followed to the same tip
    let record = chain.record_at(40, 1).checked()?.checked()?;
    let t2 = Temp::new("write-on")?;
    let (mut second, _) = HeaderChain::open(&t2.0, Net::Automated, &record).checked()?;
    assert_eq!(second.offer(main.after(40), FAR).checked()?.outcome, Outcome::Extended { added: tip - 40 });
    assert_eq!(second.tip(), chain.tip());
    // and a point can be made from that chain in its turn
    assert_eq!(second.record_at(50, 1_700_000_000).checked()?.checked()?, chain.record_at(50, 1_700_000_000).checked()?.checked()?);

    // after a change of branch the point is of the branch
    let mut fork = main.fork_at(tip - 5);
    fork.mine_salted(8, 60, 9);
    assert!(matches!(chain.offer(fork.after(tip - 5), FAR).checked()?.outcome, Outcome::Switched { .. }));
    let on_fork = without_base(serde_json::from_slice(&chain.record_at(tip - 2, 1_700_000_000).checked()?.checked()?).checked()?);
    assert_eq!(on_fork, fork.record_value(tip - 2));
    assert_ne!(on_fork, main.record_value(tip - 2));
    Ok(())
}

/// The same on real headers: a point made three headers above a real
/// Mainnet point is a record the check takes, and the real headers that
/// follow it are accepted from it.
#[test]
fn a_point_is_written_from_real_headers() -> TestResult {
    let record = point("mainnet-4113930.json")?;
    let next = next_headers("mainnet-4113930.next8")?;
    assert_eq!(next.len(), 8);
    let t = Temp::new("real-write")?;
    let (mut chain, _) = HeaderChain::open(&t.0, Net::Main, &record).checked()?;
    assert_eq!(chain.offer(&next, FAR).checked()?.outcome, Outcome::Extended { added: 8 });
    assert_eq!(chain.record_at(4_113_932, 1).checked()?, None);
    for (index, height) in (4_113_933u64..=4_113_938).enumerate() {
        let made = chain.record_at(height, 1_795_300_000).checked()?.checked()?;
        let start = checkpoint::check(&made, Net::Main).checked()?;
        assert_eq!((start.height(), start.release_time), (height, 1_795_300_000));
        assert_eq!(start.hash(), hash_bytes(next.get(index + 2).checked()?));
        assert_eq!(start.peaks.leaves(), height + 1);
        // made for the other network it is no record at all
        assert_eq!(checkpoint::check(&made, Net::Test).err(), Some(CheckError::Network));
        let t = Temp::new("real-write-on")?;
        let (mut second, _) = HeaderChain::open(&t.0, Net::Main, &made).checked()?;
        let rest = next.get(index + 3..).checked()?;
        if rest.is_empty() {
            continue;
        }
        assert_eq!(second.offer(rest, FAR).checked()?.outcome, Outcome::Extended { added: rest.len() as u64 }, "{height}");
        assert_eq!(second.tip(), chain.tip());
    }
    Ok(())
}

/// A record is written only from parts that fit together: headers in
/// their order and the peaks they were added to.
#[test]
fn a_record_is_written_only_from_what_fits() -> TestResult {
    use fly_chain_headers::checkpoint::Parts;
    Net::Automated.enter();
    let mut main = TestChain::new();
    main.mine(30, 60);
    let peaks_before = |height: usize| -> TestResult<Peaks> {
        let mut peaks = Peaks::empty();
        for header in main.headers.get(..height).checked()? {
            peaks.append(header).checked()?;
        }
        Ok(peaks)
    };
    let h = &main.headers;
    let (before_prev, before_older) = (peaks_before(29)?, peaks_before(28)?);
    let good = Parts {
        net: Net::Automated,
        anchor: h.get(30).checked()?,
        prev: h.get(29).checked()?,
        older: h.get(28).checked()?,
        before_prev: &before_prev,
        before_older: &before_older,
        release_time: 1_700_000_000,
        base: None,
    };
    let written: Value = serde_json::from_slice(&checkpoint::write(&good).checked()?).checked()?;
    assert_eq!(written, main.record_value(30));

    let (one_less, one_more) = (peaks_before(27)?, peaks_before(30)?);
    let none = |parts: Parts<'_>| assert_eq!(checkpoint::write(&parts), None);
    none(Parts { anchor: h.get(31).checked()?, ..good });
    none(Parts { prev: h.get(28).checked()?, ..good });
    none(Parts { older: h.get(27).checked()?, ..good });
    none(Parts { before_prev: &before_older, ..good });
    none(Parts { before_prev: &one_more, ..good });
    none(Parts { before_older: &one_less, ..good });
    none(Parts { before_older: &before_prev, ..good });
    none(Parts { net: Net::Main, ..good });
    // peaks of the right size from another chain
    let mut other = TestChain::new();
    other.mine_salted(30, 60, 3);
    let mut foreign = Peaks::empty();
    for header in other.headers.get(..29).checked()? {
        foreign.append(header).checked()?;
    }
    none(Parts { before_prev: &foreign, ..good });
    let mut foreign_older = Peaks::empty();
    for header in other.headers.get(..28).checked()? {
        foreign_older.append(header).checked()?;
    }
    none(Parts { before_older: &foreign_older, ..good });
    Ok(())
}

/// Everything in a record hangs on it: change any byte of any header, hash
/// or path, or any number, and the record is refused. Only the release time
/// is carried unchecked.
#[test]
fn nothing_in_a_record_can_be_changed() -> TestResult {
    let good: Value = serde_json::from_slice(&point("mainnet-4110480.json")?).checked()?;
    let check = |v: &Value| checkpoint::check(v.to_string().as_bytes(), Net::Main);
    assert!(check(&good).is_ok());
    let mut tried = 0;
    let bump = |n: &mut Value| -> TestResult {
        *n = json!(n.as_u64().checked()?.checked_add(1).checked()?.rem_euclid(256));
        Ok(())
    };
    for field in ["genesis", "header_hash"] {
        for i in 0..32 {
            let mut v = good.clone();
            bump(v.get_mut(field).checked()?.get_mut(i).checked()?)?;
            assert!(check(&v).is_err(), "{field}[{i}]");
            tried += 1;
        }
    }
    for field in ["context", "peaks", "previous_path", "older_context_path"] {
        for row in 0..(*good.get(field).checked()?).as_array().checked()?.len() {
            for i in 0..(*(*good.get(field).checked()?).get(row).checked()?).as_array().checked()?.len() {
                let mut v = good.clone();
                let cell = v.get_mut(field).checked()?.get_mut(row).checked()?.get_mut(i).checked()?;
                bump(cell)?;
                assert!(check(&v).is_err(), "{field}[{row}][{i}]");
                tried += 1;
            }
        }
    }
    assert!(tried > 2000, "{tried}");
    for (field, value) in [
        ("version", json!(2)),
        ("network", json!(2)),
        ("height", json!(4_110_481u64)),
        ("total_work", json!(1)),
        ("mmr_size", json!(8_220_951u64)),
    ] {
        let mut v = good.clone();
        (*v.get_mut(field).checked()?) = value;
        assert!(check(&v).is_err(), "{field}");
    }
    // rows taken away, added, swapped
    for field in ["context", "peaks", "previous_path", "older_context_path"] {
        let mut v = good.clone();
        (*v.get_mut(field).checked()?).as_array_mut().checked()?.pop();
        assert!(check(&v).is_err(), "{field} shorter");
        let mut v = good.clone();
        let row = (*(*v.get(field).checked()?).get(0).checked()?).clone();
        (*v.get_mut(field).checked()?).as_array_mut().checked()?.push(row);
        assert!(check(&v).is_err(), "{field} longer");
        let mut v = good.clone();
        (*v.get_mut(field).checked()?).as_array_mut().checked()?.swap(0, 1);
        assert!(check(&v).is_err(), "{field} swapped");
    }
    let mut v = good.clone();
    v.as_object_mut().checked()?.insert("extra".to_string(), json!(1));
    assert_eq!(check(&v).err(), Some(CheckError::Format), "a field this format does not have");
    for bytes in [&b""[..], b"{}", b"[]", b"null", &[b' '; 70_000][..]] {
        assert_eq!(checkpoint::check(bytes, Net::Main).err(), Some(CheckError::Format));
    }
    // the proof of the header before the one before is optional ...
    let mut v = good.clone();
    v.as_object_mut().checked()?.remove("older_context_path");
    assert!(check(&v).is_ok());
    // ... and the release time is only carried
    let mut v = good.clone();
    (*v.get_mut("release_time").checked()?) = json!(42);
    assert_eq!(check(&v).checked()?.release_time, 42);
    Ok(())
}

/// A record names three headers of one chain, in order, after the fourth
/// hard fork; headers of another branch in their places are refused even
/// though each is a valid header.
#[test]
fn a_record_holds_one_chain() -> TestResult {
    let mut main = TestChain::new();
    main.mine(20, 60); // to height 29
    let check = |v: &Value| checkpoint::check(v.to_string().as_bytes(), Net::Automated);
    let good = main.record_value(20);
    let start = check(&good).checked()?;
    assert_eq!((start.height(), start.hash()), (20, hash_bytes(main.headers.get(20).checked()?)));
    assert_eq!(start.peaks.leaves(), 21);
    for height in 14..=29 {
        assert!(checkpoint::check(&main.record(height), Net::Automated).is_ok(), "{height}");
    }
    assert_eq!(checkpoint::check(&main.record(20), Net::Main).err(), Some(CheckError::Network));
    let raw = |h: &BlockHeader| write_header(h).checked().map(|bytes| json!(bytes));
    // the header before, from another branch
    let mut other = main.fork_at(18);
    other.mine_salted(2, 60, 7);
    let mut v = good.clone();
    *v.get_mut("context").checked()?.get_mut(1).checked()? = raw(other.headers.get(19).checked()?)?;
    assert_eq!(check(&v).err(), Some(CheckError::Headers(Reject::Link)));
    // the one before that, from another branch
    let mut other = main.fork_at(17);
    other.mine_salted(1, 60, 8);
    let mut v = good.clone();
    *v.get_mut("context").checked()?.get_mut(2).checked()? = raw(other.headers.get(18).checked()?)?;
    assert_eq!(check(&v).err(), Some(CheckError::Headers(Reject::Link)));
    // the right headers in the wrong places
    let mut v = good.clone();
    *v.get_mut("context").checked()? = json!([raw(main.headers.get(20).checked()?)?, raw(main.headers.get(18).checked()?)?, raw(main.headers.get(19).checked()?)?]);
    assert_eq!(check(&v).err(), Some(CheckError::Headers(Reject::Height)));
    let mut v = good.clone();
    *v.get_mut("context").checked()? = json!([raw(main.headers.get(20).checked()?)?, raw(main.headers.get(19).checked()?)?, raw(main.headers.get(19).checked()?)?]);
    assert_eq!(check(&v).err(), Some(CheckError::Headers(Reject::Height)));
    // a whole other branch under the hash of this one
    let mut other = main.fork_at(17);
    other.mine_salted(3, 60, 9);
    let mut v = other.record_value(20);
    (*v.get_mut("header_hash").checked()?) = (*good.get("header_hash").checked()?).clone();
    assert_eq!(check(&v).err(), Some(CheckError::Format));
    // the peaks of another branch
    let mut v = good.clone();
    (*v.get_mut("peaks").checked()?) = (*other.record_value(20).get("peaks").checked()?).clone();
    assert_eq!(check(&v).err(), Some(CheckError::Peaks));
    let mut v = good.clone();
    (*v.get_mut("previous_path").checked()?) = (*other.record_value(20).get("previous_path").checked()?).clone();
    assert_eq!(check(&v).err(), Some(CheckError::Peaks));
    // a point from before the fourth hard fork cannot be continued from
    let mut v = good.clone();
    *v.get_mut("context").checked()? = json!([raw(main.headers.get(13).checked()?)?, raw(main.headers.get(12).checked()?)?, raw(main.headers.get(11).checked()?)?]);
    (*v.get_mut("height").checked()?) = json!(13);
    (*v.get_mut("header_hash").checked()?) = json!(hash_bytes(main.headers.get(13).checked()?).to_vec());
    (*v.get_mut("total_work").checked()?) = json!((*main.headers.get(13).checked()?).total_difficulty().to_num());
    assert_eq!(check(&v).err(), Some(CheckError::Headers(Reject::Unsupported)));
    Ok(())
}

fn open(t: &Temp, chain: &TestChain, start: u64) -> TestResult<(HeaderChain, Opened)> {
    Ok(HeaderChain::open(&t.0, Net::Automated, &chain.record(start)).checked()?)
}

/// A mined chain is followed from its starting point in any pieces, kept
/// across restarts, and described to a node by a locator.
#[test]
fn a_chain_is_followed_and_kept() -> TestResult {
    let mut main = TestChain::new();
    main.mine(60, 60);
    let tip = main.tip().height;
    let t = Temp::new("follow")?;
    let (mut chain, opened) = open(&t, &main, 20)?;
    assert_eq!(opened, Opened { kept: 0, cut_bytes: 0, tail: None });
    assert_eq!((chain.start().height(), chain.tip().height, chain.locator()), (20, 20, vec![hash_bytes(main.headers.get(20).checked()?)]));
    assert_eq!(chain.hash_at(19), None, "nothing is known below the starting point");
    assert_eq!(chain.offer(&[], FAR).checked()?.outcome, Outcome::Nothing);

    // in pieces, with overlap, and again
    assert_eq!(chain.offer(main.headers.get(21..=25).checked()?, FAR).checked()?.outcome, Outcome::Extended { added: 5 });
    assert_eq!(chain.offer(main.headers.get(21..=25).checked()?, FAR).checked()?.outcome, Outcome::Nothing);
    assert_eq!(chain.offer(main.headers.get(23..=30).checked()?, FAR).checked()?.outcome, Outcome::Extended { added: 5 });
    // headers at and below the starting point are known or hang in the air
    assert_eq!(chain.offer(main.headers.get(20..=31).checked()?, FAR).checked()?.outcome, Outcome::Extended { added: 1 });
    assert_eq!(chain.offer(main.headers.get(15..=18).checked()?, FAR).checked()?.outcome, Outcome::Detached);
    assert_eq!(chain.offer(main.headers.get(40..=41).checked()?, FAR).checked()?.outcome, Outcome::Detached, "a gap");
    assert_eq!(chain.offer(main.after(31), FAR).checked()?.outcome, Outcome::Extended { added: tip - 31 });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    for h in 20..=tip {
        assert_eq!(chain.hash_at(h), Some(hash_bytes(main.headers.get(usize::try_from(h).checked()?).checked()?)));
        assert_eq!(chain.header_at(h).checked()?.checked()?, (*main.headers.get(usize::try_from(h).checked()?).checked()?));
    }
    assert_eq!((chain.hash_at(tip + 1), chain.header_at(tip + 1).checked()?), (None, None));
    // the locator: the tip, then 1, 2, 4, 8 ... back, the starting point last
    let heights = chain
        .locator()
        .iter()
        .map(|hash| main.headers.iter().find(|h| hash_bytes(h) == *hash).map(|h| h.height).checked())
        .collect::<TestResult<Vec<_>>>()?;
    assert_eq!(heights, [tip, tip - 1, tip - 3, tip - 7, tip - 15, tip - 31, 20]);

    // a second process cannot have the file
    assert_eq!(HeaderChain::open(&t.0, Net::Automated, &main.record(20)).err(), Some(OpenError::Busy));
    drop(chain);
    let (chain, opened) = open(&t, &main, 20)?;
    assert_eq!(opened, Opened { kept: tip - 20, cut_bytes: 0, tail: None });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    drop(chain);
    // the file of a network is not used for another, and is left alone
    let before = std::fs::read(t.file()).checked()?;
    assert_eq!(
        HeaderChain::open(&t.0, Net::Main, &point("mainnet-4113930.json")?).err(),
        Some(OpenError::OtherStart)
    );
    assert_eq!(std::fs::read(t.file()).checked()?, before);
    assert_eq!(
        HeaderChain::open(&t.0, Net::Automated, b"not a record").err(),
        Some(OpenError::Start(CheckError::Format))
    );
    assert_eq!(std::fs::read(t.file()).checked()?, before);
    Ok(())
}

/// The file of another starting point of the same network gives way to a
/// chain from the new one: the headers above the new point are kept if
/// they follow from it, and nothing else is.
#[test]
fn the_file_of_another_point_gives_way() -> TestResult {
    let mut main = TestChain::new();
    main.mine(60, 60);
    let tip = main.tip().height;
    let t = Temp::new("other-point")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    assert_eq!(chain.replaced(), None);
    drop(chain);

    // a higher point on the same chain: what is above it is kept
    let (chain, opened) = open(&t, &main, 40)?;
    assert_eq!((chain.replaced(), chain.start().height(), chain.tip()), (Some(20), 40, {
        let (whole, _) = HeaderChain::open(&Temp::new("whole")?.0, Net::Automated, &main.record(20)).checked()?;
        let mut whole = whole;
        whole.offer(main.after(20), FAR).checked()?;
        whole.tip()
    }));
    assert_eq!(opened, Opened { kept: tip - 40, cut_bytes: 0, tail: None });
    assert!(!t.0.join(fly_chain_headers::chain::NEXT_FILE_NAME).exists());
    drop(chain);
    // opened again it is the file of its own point
    let (chain, opened) = open(&t, &main, 40)?;
    assert_eq!((chain.replaced(), opened.kept), (None, tip - 40));
    drop(chain);

    // a lower point: the file holds nothing above the old point that
    // starts right after the new one, so it starts empty
    // (and a long file left by an interrupted attempt leaves nothing behind)
    std::fs::write(t.0.join(fly_chain_headers::chain::NEXT_FILE_NAME), vec![7u8; 300]).checked()?;
    let (chain, opened) = open(&t, &main, 30)?;
    assert_eq!((chain.replaced(), opened, chain.tip().height), (Some(40), Opened { kept: 0, cut_bytes: 0, tail: None }, 30));
    drop(chain);

    // a point on another branch: the headers of the old one do not follow
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    drop(chain);
    let mut fork = main.fork_at(35);
    fork.mine_salted(30, 60, 5);
    let (mut chain, opened) = open(&t, &fork, 45)?;
    assert_eq!((chain.replaced(), opened.kept, chain.tip().height), (Some(20), 0, 45));
    assert_eq!(chain.offer(fork.after(45), FAR).checked()?.outcome, Outcome::Extended { added: fork.tip().height - 45 });
    drop(chain);

    // a file with a header that breaks the rules part way: kept up to it
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    drop(chain);
    let mut bytes = std::fs::read(t.file()).checked()?;
    let len = bytes.len();
    // the last header's proof, one bit changed
    (*bytes.get_mut(len - 20).checked()?) ^= 1;
    std::fs::write(t.file(), &bytes).checked()?;
    let (chain, opened) = open(&t, &main, 40)?;
    assert_eq!((chain.replaced(), opened.kept), (Some(20), tip - 41));
    assert_eq!(opened.cut_bytes, 2 + write_header(main.tip()).checked()?.len() as u64);
    let tail = opened.tail.checked()?;
    assert_eq!((tail.last_accepted, tail.header_height), (tip - 1, Some(tip)));
    assert!(matches!(tail.reason, TailReason::Rule(_)));

    // a second process cannot replace what the first holds
    let busy = HeaderChain::open(&t.0, Net::Automated, &main.record(50)).err();
    assert_eq!(busy, Some(OpenError::Busy));
    drop(chain);

    // what an interrupted replacement left behind is no obstacle
    std::fs::write(t.0.join(fly_chain_headers::chain::NEXT_FILE_NAME), b"half a file").checked()?;
    let (chain, opened) = open(&t, &main, 50)?;
    assert_eq!((chain.replaced(), opened.kept), (Some(40), tip - 51));
    assert_eq!((opened.cut_bytes, opened.tail), (0, None));
    Ok(())
}

#[test]
fn initial_prologue_is_published_whole_and_legacy_prefix_is_preserved() -> TestResult {
    let mut main = TestChain::new();
    main.mine(22, 60);
    let t = Temp::new("first-header")?;
    let stage = t.0.join(NEXT_FILE_NAME);
    std::fs::create_dir(&stage).checked()?;
    assert!(open(&t, &main, 20).is_err());
    assert!(!t.file().exists());
    std::fs::remove_dir(&stage).checked()?;
    for n in [4, 9, 48] {
        drop(open(&t, &main, 20)?);
        let prologue = std::fs::read(t.file()).checked()?;
        let prefix = prologue.get(..n).checked()?;
        std::fs::write(t.file(), prefix).checked()?;
        // Failure before backup publication must leave the old original.
        std::fs::create_dir(&stage).checked()?;
        assert!(open(&t, &main, 20).is_err());
        assert_eq!(std::fs::read(t.file()).checked()?, prefix);
        std::fs::remove_dir(&stage).checked()?;
        let (chain, opened) = open(&t, &main, 20)?;
        assert_eq!((chain.tip().height, opened.cut_bytes), (20, 0));
        drop(chain);
        let suffix: String = prefix.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(std::fs::read(t.0.join(format!("headers.partial-{suffix}.bak"))).checked()?, prefix);
        assert_eq!(std::fs::read(t.file()).checked()?, prologue);
    }
    for foreign in [b"OTHER".as_slice(), b"FLYHDR1\n\xff"] {
        std::fs::write(t.file(), foreign).checked()?;
        assert_eq!(HeaderChain::open(&t.0, Net::Automated, &main.record(20)).err(), Some(OpenError::OtherStart));
        assert_eq!(std::fs::read(t.file()).checked()?, foreign);
    }
    Ok(())
}

#[test]
fn migration_reports_torn_source_record_once() -> TestResult {
    use std::io::Write;
    let mut main = TestChain::new();
    main.mine(40, 60);
    let t = Temp::new("source-tail")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    let tip = chain.tip().height;
    drop(chain);
    std::fs::OpenOptions::new().append(true).open(t.file()).checked()?.write_all(&[7]).checked()?;
    let (chain, opened) = open(&t, &main, 30)?;
    assert_eq!(opened, Opened { kept: tip - 30, cut_bytes: 1, tail: Some(DiscardedTail {
        last_accepted: tip, header_height: None, reason: TailReason::Incomplete,
    }) });
    drop(chain);
    let (_chain, opened) = open(&t, &main, 30)?;
    assert_eq!(opened, Opened { kept: tip - 30, cut_bytes: 0, tail: None });
    Ok(())
}

/// A power loss during an append can leave the new length without the data.
/// Whatever stands after the published headers is cut; damage among them is
/// refused and the file is left as it is.
#[test]
fn a_published_file_drops_any_damaged_tail_but_no_published_header() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60);
    let dir = Temp::new("published-tail")?;
    let record = main.record(20);
    let (mut chain, _) = open(&dir, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    let tip = chain.tip();
    drop(chain);
    let whole = std::fs::read(dir.file()).checked()?;
    let framed = |raw: &[u8]| -> TestResult<Vec<u8>> {
        let mut bytes = u16::try_from(raw.len()).checked()?.to_le_bytes().to_vec();
        bytes.extend_from_slice(raw);
        Ok(bytes)
    };
    let raw = write_header(main.tip()).checked()?;
    let tails = [
        (vec![0; 600], TailReason::InvalidLength),
        (vec![1, 0, 0], TailReason::InvalidEncoding),
        // The same header again can be read but does not follow itself.
        (framed(&raw)?, TailReason::Rule(Reject::Height)),
        (vec![7], TailReason::Incomplete),
    ];
    let start = checkpoint::check(&record, Net::Automated).checked()?;
    for (tail, reason) in tails {
        let mut damaged = whole.clone();
        damaged.extend_from_slice(&tail);
        std::fs::write(dir.file(), &damaged).checked()?;
        // Inspection sees the verified prefix and repairs nothing.
        let seen = HeaderChain::inspect_published(&dir.0, start.clone(), tip.total_work, tip.hash, |c| c.tip()).checked()?;
        assert_eq!(seen, tip);
        assert_eq!(std::fs::read(dir.file()).checked()?, damaged);
        let (chain, opened) = HeaderChain::open_published(
            &dir.0, Net::Automated, &record, tip.total_work, tip.hash).checked()?;
        assert_eq!(chain.tip(), tip);
        assert_eq!(opened.cut_bytes, tail.len() as u64);
        assert_eq!(opened.tail.checked()?.reason, reason);
        drop(chain);
        assert_eq!(std::fs::read(dir.file()).checked()?, whole);
    }
    // The last published record, its length zeroed or one byte of it changed.
    let last = whole.len() - raw.len() - 2;
    for (at, len) in [(last, 2), (last + 40, 1)] {
        let mut damaged = whole.clone();
        for byte in damaged.get_mut(at..at + len).checked()? {
            *byte = if len == 2 { 0 } else { *byte ^ 1 };
        }
        std::fs::write(dir.file(), &damaged).checked()?;
        let refused = HeaderChain::open_published(
            &dir.0, Net::Automated, &record, tip.total_work, tip.hash).err();
        assert_eq!(refused, Some(OpenError::Io(std::io::ErrorKind::InvalidData)));
        assert_eq!(std::fs::read(dir.file()).checked()?, damaged);
    }
    Ok(())
}

#[test]
fn legacy_offline_inspection_keeps_its_lock_and_creates_no_files() -> TestResult {
    let mut main = TestChain::new();
    main.mine(22, 60);
    let dir = Temp::new("offline-reader")?;
    let record = main.record(20);
    let (chain, _) = open(&dir, &main, 20)?;
    let tip = chain.tip();
    drop(chain);
    let guard = dir.0.join("headers.lock");
    std::fs::remove_file(&guard).checked()?;
    let start = checkpoint::check(&record, Net::Automated).checked()?;
    let observed = HeaderChain::inspect_published(&dir.0, start.clone(), tip.total_work, tip.hash, |c| c.tip()).checked()?;
    assert_eq!(observed, tip);
    assert!(!guard.exists());
    for _ in 0..2 {
        let busy = HeaderChain::inspect_published(&dir.0, start.clone(), tip.total_work, tip.hash,
            |_| HeaderChain::open(&dir.0, Net::Automated, &record).err()).checked()?;
        assert_eq!(busy, Some(OpenError::Busy));
    }
    assert_eq!(open(&dir, &main, 20)?.0.tip(), tip);
    Ok(())
}

#[test]
fn migration_reports_a_repeated_start_header_in_the_suffix() -> TestResult {
    use std::io::Write;
    let mut main = TestChain::new();
    main.mine(30, 60);
    let t = Temp::new("repeated-start")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.headers.get(21..=30).checked()?, FAR).checked()?;
    drop(chain);
    let raw = write_header(main.headers.get(30).checked()?).checked()?;
    let mut file = std::fs::OpenOptions::new().append(true).open(t.file()).checked()?;
    file.write_all(&u16::try_from(raw.len()).checked()?.to_le_bytes()).checked()?;
    file.write_all(&raw).checked()?;
    drop(file);
    let (chain, opened) = open(&t, &main, 30)?;
    assert_eq!(chain.tip().height, 30);
    assert_eq!(opened, Opened { kept: 0, cut_bytes: 2 + raw.len() as u64, tail: Some(DiscardedTail {
        last_accepted: 30, header_height: Some(30), reason: TailReason::Rule(Reject::Height),
    }) });
    Ok(())
}

/// A header that breaks a rule is not written, whatever came with it; the
/// valid headers before it are.
#[test]
fn a_header_that_breaks_a_rule_is_refused() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60);
    let tip = usize::try_from(main.tip().height).checked()?;
    let latest = main.headers.get(tip).checked()?;
    let previous = main.headers.get(tip.checked_sub(1).checked()?).checked()?;
    let work = latest.total_difficulty() - previous.total_difficulty();
    let honest = main.next_after(tip, 60, 0);
    let remined = |change: &dyn Fn(&mut BlockHeader)| {
        let mut h = honest.clone();
        change(&mut h);
        TestChain::remine(&mut h, work);
        h
    };
    let cases: Vec<(&str, BlockHeader, Reject)> = vec![
        ("the proof does not fit the header", { let mut h = honest.clone(); h.output_mmr_size += 1; h }, Reject::Pow),
        ("no commitment to the headers before", remined(&|h| h.prev_root = h.prev_hash), Reject::Root),
        ("time stands still", remined(&|h| h.timestamp = latest.timestamp), Reject::Time),
        ("time runs backwards", remined(&|h| h.timestamp = previous.timestamp), Reject::Time),
        (
            "more work claimed than the rule gives, and paid for",
            {
                let mut h = honest.clone();
                h.pow.total_difficulty = h.pow.total_difficulty + Difficulty::from_num(1);
                TestChain::remine(&mut h, work + Difficulty::from_num(1));
                h
            },
            Reject::Difficulty,
        ),
        (
            "work claimed that the proof does not pay for",
            {
                let mut h = honest.clone();
                h.pow.total_difficulty = h.pow.total_difficulty + Difficulty::from_num(100_000_000);
                TestChain::remine(&mut h, work);
                h
            },
            Reject::Work,
        ),
        ("less work claimed than the rule gives", remined(&|h| h.pow.total_difficulty = h.pow.total_difficulty - Difficulty::from_num(1)), Reject::Difficulty),
        ("no work claimed", remined(&|h| h.pow.total_difficulty = latest.pow.total_difficulty), Reject::Work),
        ("no new output", remined(&|h| h.output_mmr_size = latest.output_mmr_size), Reject::Sizes),
        ("no new kernel", remined(&|h| h.kernel_mmr_size = latest.kernel_mmr_size), Reject::Sizes),
        (
            "a block heavier than any",
            remined(&|h| h.output_mmr_size = pmmr::insertion_to_pmmr_index(latest.output_mmr_count().saturating_add(12))),
            Reject::Weight,
        ),
        ("a chain heavier than all its blocks", remined(&|h| h.output_mmr_size = pmmr::insertion_to_pmmr_index(1_000_000)), Reject::Weight),
        ("a version from the past", remined(&|h| h.version = grin_core::core::block::HeaderVersion(4)), Reject::Version),
        ("a version from the future", remined(&|h| h.version = grin_core::core::block::HeaderVersion(6)), Reject::Version),
    ];
    for (what, bad, reject) in cases {
        let t = Temp::new("rule")?;
        let (mut chain, _) = open(&t, &main, 20)?;
        // after valid ones: those are kept, it is not
        let mut batch = main.after(20).to_vec();
        batch.push(bad.clone());
        let offered = chain.offer(&batch, FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad), (Outcome::Extended { added: 19 }, Some(reject)), "{what}");
        assert_eq!(chain.tip().hash, hash_bytes(main.tip()), "{what}");
        // alone
        let offered = chain.offer(std::slice::from_ref(&bad), FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad), (Outcome::Nothing, Some(reject)), "{what}");
        assert_eq!(chain.tip().hash, hash_bytes(main.tip()), "{what}");
        drop(chain);
        let (mut chain, opened) = open(&t, &main, 20)?;
        assert_eq!(opened, Opened { kept: 19, cut_bytes: 0, tail: None }, "{what}");
        // and the honest header still fits
        assert_eq!(chain.offer(std::slice::from_ref(&honest), FAR).checked()?.outcome, Outcome::Extended { added: 1 }, "{what}");
    }
    // the rules, asked directly
    Net::Automated.enter();
    let (older, prev) = (main.headers.get(tip - 1).checked()?, main.headers.get(tip).checked()?);
    assert_eq!(rules::check_step(older, prev, &honest), Ok(()));
    assert_eq!(rules::check_step(prev, older, &honest), Err(Reject::Height));
    assert_eq!(rules::check_step(main.headers.get(tip - 2).checked()?, prev, &honest), Err(Reject::Height));
    let mut stranger = main.fork_at(tip as u64 - 1);
    stranger.mine_salted(1, 60, 9);
    assert_eq!(rules::check_step(older, stranger.tip(), &honest), Err(Reject::Link));
    assert_eq!(rules::check_alone(main.headers.get(11).checked()?), Err(Reject::Unsupported), "before the fourth hard fork");
    // one header by itself: the bound on the whole chain's counts
    let mut bloated = honest.clone();
    bloated.output_mmr_size = pmmr::insertion_to_pmmr_index(1_000_000);
    TestChain::remine(&mut bloated, work);
    assert_eq!(rules::check_alone(&bloated), Err(Reject::Weight));
    let mut within = honest.clone();
    within.output_mmr_size = pmmr::insertion_to_pmmr_index(400);
    TestChain::remine(&mut within, work);
    assert_eq!(rules::check_alone(&within), Ok(()), "many outputs in the chain, not in one block");
    assert_eq!(rules::check_alone(main.headers.get(12).checked()?), Ok(()));

    // a header from the future is neither applied nor called invalid
    let t = Temp::new("clock")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    let time = |h: usize| u64::try_from(main.headers.get(h).checked()?.timestamp.timestamp()).checked();
    let limit = grin_core::global::get_future_time_limit();
    let offered = chain.offer(main.after(20), time(25)?.checked_sub(limit).checked()?).checked()?;
    assert_eq!((offered.outcome, offered.bad, offered.held), (Outcome::Extended { added: 5 }, None, true));
    let offered = chain.offer(main.after(20), time(25)?.checked_sub(limit).checked()?).checked()?;
    assert_eq!((offered.outcome, offered.held), (Outcome::Nothing, true));
    let boundary = time(30)?.checked_sub(limit).checked()?;
    let offered = chain.offer(main.headers.get(21..=30).checked()?, boundary).checked()?;
    assert_eq!((offered.outcome, offered.held), (Outcome::Extended { added: 5 }, false), "its time has come");
    let header = main.headers.get(30).checked()?;
    assert!(!rules::ahead_of(header, boundary) && rules::ahead_of(header, boundary.checked_sub(1).checked()?));
    // more than a node sends at once is not taken at once
    let mut long = TestChain::new();
    long.mine(MAX_BATCH + 20, 60);
    let t = Temp::new("batch")?;
    let (mut chain, _) = open(&t, &long, 14)?;
    assert_eq!(chain.offer(long.after(14), FAR).checked()?.outcome, Outcome::Extended { added: MAX_BATCH as u64 });
    Ok(())
}

/// The chain changes branch for more work and for nothing else, and what
/// the file holds afterwards is the new branch.
#[test]
fn a_branch_wins_only_by_work() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60); // to height 39
    let top = main.tip().height;
    let mut side = main.fork_at(30);
    side.mine_salted(usize::try_from(top.checked_sub(30).checked()?).checked()?, 60, 100);
    assert_eq!(side.tip().total_difficulty(), main.tip().total_difficulty(), "same pace, same work");
    assert_ne!(side.tip().hash(), main.tip().hash());

    let t = Temp::new("fork")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    // a branch with less work, then with the same: it waits
    assert_eq!(chain.offer(side.headers.get(31..=35).checked()?, FAR).checked()?.outcome, Outcome::Side { height: 35 });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    assert_eq!((*chain.locator().get(0).checked()?), hash_bytes(side.headers.get(35).checked()?), "whoever is on the branch is asked to continue it");
    assert_eq!(chain.offer(side.headers.get(36..=usize::try_from(top).checked()?).checked()?, FAR).checked()?.outcome, Outcome::Side { height: top });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()), "the first seen stays at equal work");
    // one more header: more work
    side.mine_salted(1, 60, 200);
    assert_eq!(
        chain.offer(side.headers.get(usize::try_from(top).checked()? + 1..).checked()?, FAR).checked()?.outcome,
        Outcome::Switched { from: 30, removed: top - 30, added: top - 30 + 1 }
    );
    assert_eq!(chain.tip().hash, hash_bytes(side.tip()));
    for h in 20..=top + 1 {
        assert_eq!(chain.hash_at(h), Some(hash_bytes(side.headers.get(usize::try_from(h).checked()?).checked()?)));
        assert_eq!(chain.header_at(h).checked()?.checked()?, (*side.headers.get(usize::try_from(h).checked()?).checked()?));
    }
    drop(chain);
    let (mut chain, opened) = open(&t, &main, 20)?;
    assert_eq!(opened, Opened { kept: top + 1 - 20, cut_bytes: 0, tail: None });
    assert_eq!(chain.tip().hash, hash_bytes(side.tip()));
    // the old branch is now the lighter one; it wins back with more work
    assert_eq!(chain.offer(main.after(30), FAR).checked()?.outcome, Outcome::Side { height: top });
    main.mine(2, 60);
    assert_eq!(
        chain.offer(main.after(top), FAR).checked()?.outcome,
        Outcome::Switched { from: 30, removed: top + 1 - 30, added: top + 2 - 30 }
    );
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));

    // an invalid header does not help a branch
    let mut cheat = main.fork_at(38);
    let mut bad = cheat.next_after(38, 60, 400);
    bad.pow.total_difficulty = bad.pow.total_difficulty + Difficulty::from_num(1_000_000);
    TestChain::remine(&mut bad, Difficulty::from_num(1));
    let offered = chain.offer(&[bad], FAR).checked()?;
    assert_eq!((offered.outcome, offered.bad), (Outcome::Nothing, Some(Reject::Work)));
    cheat.mine_salted(1, 60, 500);
    assert_eq!(chain.offer(cheat.after(38), FAR).checked()?.outcome, Outcome::Side { height: 39 });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));

    // a branch that leaves the chain too far back is reported, not followed
    chain.set_max_reorg(3);
    let mut deep = main.fork_at(37);
    deep.mine_salted(8, 60, 600);
    assert!(deep.tip().total_difficulty() > main.tip().total_difficulty());
    assert_eq!(chain.offer(deep.after(37), FAR).checked()?.outcome, Outcome::TooDeep { depth: 4 });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    // A later real header with a missing parent is not evidence of a fork.
    assert!(chain.fork_probe(deep.tip()).checked()?.is_none());
    let branch = deep.after(37);
    let survey = chain.survey_base(37).checked()?;
    // A new worker thread may previously have handled another network.
    let earlier = chain.survey_base(20).checked()?;
    let other = std::thread::scope(|scope| {
        scope.spawn(|| {
            Net::Main.enter();
            earlier.verified_work(deep.after(20), FAR)
        }).join().ok()
    });
    assert_eq!(other.flatten(), Some(deep.tip().total_difficulty().to_num()));
    assert_eq!(survey.verified_work(branch, FAR), Some(deep.tip().total_difficulty().to_num()));
    assert_eq!(survey.verified_work(branch, 0), None);
    assert_eq!(survey.verified_work(branch.get(1..).checked()?, FAR), None);
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    let mut probe = chain.fork_probe(branch.get(0).checked()?).checked()?.checked()?;
    assert!(probe.extend(&chain, branch.get(..2).checked()?, FAR));
    assert!(!probe.heavier_than(&chain));
    let mut broken = (*branch.get(2).checked()?).clone();
    broken.prev_root = Default::default();
    assert!(!probe.extend(&chain, &[broken], FAR));
    let mut probe = chain.fork_probe(branch.get(0).checked()?).checked()?.checked()?;
    assert!(probe.extend(&chain, branch, FAR));
    assert!(probe.heavier_than(&chain));
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    // a branch from the starting point itself
    chain.set_max_reorg(u64::MAX);
    let mut root = main.fork_at(20);
    root.mine_salted(30, 60, 700);
    assert!(root.tip().total_difficulty() > main.tip().total_difficulty());
    assert_eq!(
        chain.offer(root.after(20), FAR).checked()?.outcome,
        Outcome::Switched { from: 20, removed: main.tip().height - 20, added: 30 }
    );
    drop(chain);
    let (chain, opened) = open(&t, &main, 20)?;
    assert_eq!((opened.kept, chain.tip().hash), (30, hash_bytes(root.tip())));
    Ok(())
}

/// A branch comes in parts and is lighter until the last of them. Short forks
/// from somebody else in between must not cost the parts already verified, and
/// neither must a late copy of one of its own parts.
#[test]
fn another_fork_does_not_take_away_a_waiting_branch() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60); // to height 39
    let mut long = main.fork_at(22);
    long.mine_salted(20, 60, 100); // to height 42, heavier in the end

    let t = Temp::new("two-forks")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    assert_eq!(chain.offer(long.headers.get(23..=35).checked()?, FAR).checked()?.outcome, Outcome::Side { height: 35 });
    // stale blocks are free to send again: many of them, each more than once
    for salt in 0..6 {
        let mut stale = main.fork_at(33 + salt);
        stale.mine_salted(1, 60, 300 + salt);
        for _ in 0..2 {
            assert_eq!(chain.offer(stale.after(33 + salt), FAR).checked()?.outcome, Outcome::Side { height: 34 + salt });
        }
    }
    let locator = chain.locator();
    assert!(locator.contains(&hash_bytes(long.headers.get(35).checked()?)), "its next part is still asked for");
    assert!(locator.len() <= 20);
    // a late copy of a part in the middle is known, and a copy that goes on is used
    assert_eq!(chain.offer(long.headers.get(26..=30).checked()?, FAR).checked()?.outcome, Outcome::Side { height: 30 });
    assert_eq!(chain.offer(long.headers.get(31..=37).checked()?, FAR).checked()?.outcome, Outcome::Side { height: 37 });
    let mut bad = long.headers.get(38).checked()?.clone();
    bad.prev_root = Default::default();
    TestChain::remine(&mut bad, Difficulty::from_num(1));
    assert!(chain.offer(&[bad], FAR).checked()?.bad.is_some());
    assert_eq!(chain.offer(long.after(37), FAR).checked()?.outcome, Outcome::Switched { from: 22, removed: 17, added: 20 });
    assert_eq!(chain.tip().hash, hash_bytes(long.tip()));
    Ok(())
}

/// The difficulty follows the pace of the blocks, and with it the work of a
/// branch: of two branches of the same length the one whose blocks came
/// faster is the heavier. A header that claims another difficulty than the
/// rule gives is refused whichever way it errs.
#[test]
fn work_follows_the_pace_of_the_blocks() -> TestResult {
    // high enough for the rule's rounding to move it
    let mut main = TestChain::with_work(280);
    main.mine(12, 60); // to height 21
    let step = |c: &TestChain, h: usize| -> TestResult<u64> {
        let previous = c.headers.get(h.checked_sub(1).checked()?).checked()?.total_difficulty();
        let current = c.headers.get(h).checked()?.total_difficulty();
        Ok((current - previous).to_num())
    };
    assert_eq!((step(&main, 14)?, step(&main, 21)?), (280, 280), "one block a minute: unchanged");
    let mut slow = main.fork_at(18);
    slow.mine_salted(3, 600, 1);
    let mut fast = main.fork_at(18);
    fast.mine_salted(3, 5, 2);
    let slow_step = step(&slow, 21)?;
    let fast_step = step(&fast, 21)?;
    assert!(slow_step < 280 && fast_step > 280, "{slow_step} {fast_step}");

    let t = Temp::new("pace")?;
    let (mut chain, _) = open(&t, &main, 14)?;
    assert_eq!(chain.offer(main.after(14), FAR).checked()?.outcome, Outcome::Extended { added: 7 });
    assert_eq!(chain.offer(slow.after(18), FAR).checked()?.outcome, Outcome::Side { height: 21 });
    assert_eq!(
        chain.offer(fast.after(18), FAR).checked()?.outcome,
        Outcome::Switched { from: 18, removed: 3, added: 3 }
    );
    assert_eq!(chain.tip().total_work, fast.tip().total_difficulty().to_num());
    // after fast blocks the next header must carry the raised difficulty
    let honest = fast.next_after(21, 60, 3);
    let due = honest.total_difficulty() - fast.tip().total_difficulty();
    assert!(due.to_num() > fast_step, "the last block came after five seconds");
    for (claimed, reject) in [(due.to_num() - 1, Reject::Difficulty), (fast_step, Reject::Difficulty), (due.to_num() + 1, Reject::Difficulty)] {
        let mut h = honest.clone();
        h.pow.total_difficulty = fast.tip().total_difficulty() + Difficulty::from_num(claimed);
        // with proof of work to spare, so that only the rule can refuse it
        TestChain::remine(&mut h, Difficulty::from_num(due.to_num() + 1));
        let offered = chain.offer(&[h], FAR).checked()?;
        assert_eq!((offered.outcome, offered.bad), (Outcome::Nothing, Some(reject)), "claimed {claimed}, due {}", due.to_num());
    }
    assert_eq!(chain.offer(std::slice::from_ref(&honest), FAR).checked()?.outcome, Outcome::Extended { added: 1 });
    drop(chain);
    let (mut chain, opened) = open(&t, &main, 14)?;
    assert_eq!(opened.kept, 8, "the file holds the heavier branch and it verifies again");

    // work decides, not length: a long branch of slow blocks loses to a
    // shorter branch of fast ones
    fast.headers.push(honest);
    let mut long = fast.fork_at(22);
    long.mine_salted(40, 600, 10);
    assert_eq!(chain.offer(long.after(22), FAR).checked()?.outcome, Outcome::Extended { added: 40 });
    let mut short = fast.fork_at(22);
    short.mine_salted(25, 5, 20);
    assert!(short.tip().total_difficulty() > long.tip().total_difficulty(), "25 fast blocks outweigh 40 slow ones");
    assert_eq!(chain.offer(short.headers.get(23..=40).checked()?, FAR).checked()?.outcome, Outcome::Side { height: 40 });
    let failed = chain.offer_before_switch(short.headers.get(41..).checked()?, FAR, |former, shared, replacing_height| {
        assert_eq!((shared, replacing_height), (22, 47));
        assert_eq!(former.tip().hash, hash_bytes(long.tip()));
        Err(std::io::Error::other("test cursor storage unavailable"))
    });
    assert!(failed.is_err());
    assert!(chain.switch_pending());
    assert_eq!(chain.tip().hash, hash_bytes(long.tip()));
    assert_eq!(chain.offer(std::slice::from_ref(long.tip()), FAR).checked()?.outcome, Outcome::Nothing);
    assert!(chain.switch_pending(), "a duplicate of the selected tip cannot unblock the failed write");
    drop(chain);
    let (mut chain, _) = open(&t, &main, 14)?;
    assert_eq!(chain.tip().hash, hash_bytes(long.tip()), "restart still uses the old chain");
    assert!(chain.offer_before_switch(short.after(22), FAR, |_, _, _| {
        Err(std::io::Error::other("test cursor storage is still unavailable"))
    }).is_err());
    assert_eq!(
        chain.retry_switch(|former, shared, replacing_height| {
            assert_eq!((shared, replacing_height), (22, 47));
            assert_eq!(former.tip().hash, hash_bytes(long.tip()));
            Ok(())
        }).checked()?,
        Outcome::Switched { from: 22, removed: 40, added: 25 }
    );
    assert!(!chain.switch_pending(), "a successful local retry clears the pending switch");
    assert_eq!((chain.tip().height, chain.tip().hash), (47, hash_bytes(short.tip())));
    assert_eq!(chain.hash_at(48), None);
    drop(chain);
    // nothing of the longer branch is left in the file
    let record_len = 2 + write_header(short.tip()).checked()?.len();
    assert_eq!(std::fs::read(t.file()).checked()?.len(), 49 + 33 * record_len);
    let (chain, opened) = open(&t, &main, 14)?;
    assert_eq!((opened, chain.tip().hash), (Opened { kept: 33, cut_bytes: 0, tail: None }, hash_bytes(short.tip())));
    Ok(())
}

#[test]
fn deferred_switch_is_cleared_when_the_selected_branch_overtakes_it() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60);
    let mut side = main.fork_at(37);
    side.mine_salted(3, 60, 300);
    let other = main.fork_at(37).mine_salted(1, 60, 400).tip().clone();
    let t = Temp::new("deferred-switch-overtaken")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    chain.offer(main.after(20), FAR).checked()?;
    assert!(chain.offer_before_switch(side.after(37), FAR, |_, _, _| {
        Err(std::io::Error::other("test cursor storage unavailable"))
    }).is_err());
    assert_eq!(chain.offer(&[other], FAR).checked()?.outcome, Outcome::Nothing);
    assert!(chain.switch_pending(), "an unrelated lighter branch cannot replace the pending candidate");
    main.mine(2, 60);
    assert!(main.tip().total_difficulty() > side.tip().total_difficulty());
    assert_eq!(chain.offer(main.after(39), FAR).checked()?.outcome, Outcome::Extended { added: 2 });
    assert!(!chain.switch_pending());
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    assert_eq!(chain.retry_switch(|_, _, _| Err(std::io::Error::other("no pending write"))).checked()?, Outcome::Nothing);
    Ok(())
}

#[test]
fn a_failed_branch_stage_keeps_the_old_file_and_the_verified_candidate() -> TestResult {
    let mut main = TestChain::new();
    main.mine(30, 60);
    let mut side = main.fork_at(37);
    side.mine_salted(3, 60, 700);
    for locally_published in [false, true] {
        let dir = Temp::new("branch-staging-unavailable")?;
        let (mut chain, _) = open(&dir, &main, 20)?;
        chain.offer(main.after(20), FAR).checked()?;
        let tip = chain.tip();
        drop(chain);
        let open_selected = || {
            if locally_published {
                HeaderChain::open_published(
                    &dir.0, Net::Automated, &main.record(20), tip.total_work, tip.hash,
                ).checked()
            } else {
                open(&dir, &main, 20)
            }
        };
        let current = std::fs::read(dir.file()).checked()?;
        let stage = dir.0.join(NEXT_FILE_NAME);
        std::fs::create_dir(&stage).checked()?;
        let (mut chain, _) = open_selected()?;
        assert!(chain.offer(side.after(37), FAR).is_err());
        assert!(chain.switch_pending());
        assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
        // Check the durable bytes after releasing the exclusive lock.
        drop(chain);
        assert_eq!(std::fs::read(dir.file()).checked()?, current);

        // Repeat the failure in a reopened chain and retry this candidate
        // from memory, with no further reply from a peer.
        let (mut chain, _) = open_selected()?;
        assert!(chain.offer(side.after(37), FAR).is_err());
        std::fs::remove_dir(stage).checked()?;
        assert_eq!(chain.retry_switch(|_, _, _| Ok(())).checked()?,
            Outcome::Switched { from: 37, removed: 2, added: 3 });
        assert!(!chain.switch_pending());
        drop(chain);
        let (chain, _) = open(&dir, &main, 20)?;
        assert_eq!(chain.tip().hash, hash_bytes(side.tip()));
    }
    Ok(())
}

/// Whatever happened to the file, what is used after opening it is a chain
/// that verified: a torn end and changed bytes are cut off and fetched again.
#[test]
fn the_file_is_verified_whenever_it_is_opened() -> TestResult {
    let mut main = TestChain::new();
    main.mine(1100, 60);
    let tip = main.tip().height;
    let t = Temp::new("file")?;
    let (mut chain, _) = open(&t, &main, 20)?;
    for batch in main.after(20).chunks(MAX_BATCH) {
        chain.offer(batch, FAR).checked()?;
    }
    assert_eq!(chain.tip().height, tip);
    // a branch from above the first remembered peaks, and one from below
    let mut high = main.fork_at(tip - 40);
    high.mine_salted(41, 5, 800);
    assert_eq!(chain.offer(high.after(tip - 40), FAR).checked()?.outcome, Outcome::Switched { from: tip - 40, removed: 40, added: 41 });
    let mut low = high.fork_at(tip - 300);
    low.mine_salted(400, 5, 900);
    assert_eq!(
        chain.offer(low.after(tip - 300), FAR).checked()?.outcome,
        Outcome::Switched { from: tip - 300, removed: 301, added: 400 }
    );
    let top = low.tip().height;
    assert_eq!(chain.tip().hash, hash_bytes(low.tip()));
    drop(chain);
    let whole = std::fs::read(t.file()).checked()?;
    let record_len = 2 + write_header(low.tip()).checked()?.len();

    // a torn last record
    std::fs::write(t.file(), whole.get(..whole.len() - 7).checked()?).checked()?;
    let (mut chain, opened) = open(&t, &low, 20)?;
    assert_eq!(opened, Opened { kept: top - 21, cut_bytes: record_len as u64 - 7,
        tail: Some(DiscardedTail { last_accepted: top - 1, header_height: None, reason: TailReason::Incomplete }) });
    assert_eq!(chain.tip().height, top - 1);
    assert_eq!(chain.offer(low.after(top - 1), FAR).checked()?.outcome, Outcome::Extended { added: 1 });
    drop(chain);
    assert_eq!(std::fs::read(t.file()).checked()?, whole, "the same bytes again");

    // rubbish after the end
    let mut longer = whole.clone();
    longer.extend_from_slice(&[0xAB; 1000]);
    std::fs::write(t.file(), &longer).checked()?;
    let (chain, opened) = open(&t, &low, 20)?;
    assert_eq!(opened, Opened { kept: top - 20, cut_bytes: 1000,
        tail: Some(DiscardedTail { last_accepted: top, header_height: None, reason: TailReason::InvalidLength }) });
    drop(chain);
    assert_eq!(std::fs::read(t.file()).checked()?, whole);

    // one changed byte in the 500th header: the chain ends before it
    let mut bent = whole.clone();
    let at = 49 + 499 * record_len + 100;
    (*bent.get_mut(at).checked()?) ^= 0x40;
    std::fs::write(t.file(), &bent).checked()?;
    let (mut chain, opened) = open(&t, &low, 20)?;
    assert_eq!(opened.kept, 499);
    assert_eq!(usize::try_from(opened.cut_bytes).checked()?, whole.len() - 49 - 499 * record_len);
    assert_eq!(chain.tip().hash, hash_bytes(low.headers.get(20 + 499).checked()?));
    for batch in low.after(20 + 499).chunks(MAX_BATCH) {
        chain.offer(batch, FAR).checked()?;
    }
    assert_eq!(chain.tip().hash, hash_bytes(low.tip()));
    drop(chain);
    assert_eq!(std::fs::read(t.file()).checked()?, whole);

    // a valid header of another chain spliced in: it does not follow
    let mut spliced = (*whole.get(..49 + 10 * record_len).checked()?).to_vec();
    let foreign = main.fork_at(29).mine_salted(2, 60, 1000).tip().clone();
    assert_eq!(foreign.height, 31);
    let raw = write_header(&foreign).checked()?;
    spliced.extend_from_slice(&u16::try_from(raw.len()).checked()?.to_le_bytes());
    spliced.extend_from_slice(&raw);
    spliced.extend_from_slice(whole.get(49 + 11 * record_len..).checked()?);
    std::fs::write(t.file(), &spliced).checked()?;
    let (_, opened) = open(&t, &low, 20)?;
    assert_eq!(opened.kept, 10);
    assert_eq!(opened.tail, Some(DiscardedTail {
        last_accepted: 30, header_height: Some(31), reason: TailReason::Rule(Reject::Link)
    }));

    // A second open sees only the repaired prefix.
    let (chain, clean) = open(&t, &low, 20)?;
    assert_eq!((clean.tail, clean.cut_bytes, chain.tip().height), (None, 0, 30));
    drop(chain);

    // A complete, undecodable record has no trustworthy claimed height.
    let mut malformed = (*whole.get(..49 + 10 * record_len).checked()?).to_vec();
    malformed.extend_from_slice(&[1, 0, 0]);
    std::fs::write(t.file(), malformed).checked()?;
    let (_, opened) = open(&t, &low, 20)?;
    assert_eq!(opened.tail, Some(DiscardedTail {
        last_accepted: 30, header_height: None, reason: TailReason::InvalidEncoding
    }));

    // a file that is no header file at all is not touched
    std::fs::write(t.file(), b"something else entirely, long enough to hold a head of forty-nine bytes").checked()?;
    assert_eq!(HeaderChain::open(&t.0, Net::Automated, &low.record(20)).err(), Some(OpenError::OtherStart));
    assert!(std::fs::read(t.file()).checked()?.starts_with(b"something else"));
    Ok(())
}

#[test]
fn pending_branch_reports_the_current_depth_limit() -> TestResult {
    let mut main = TestChain::new();
    main.mine(12, 60);
    let mut side = main.fork_at(18);
    side.mine_salted(3, 60, 1);
    let dir = Temp::new("pending-depth-limit")?;
    let (mut chain, _) = open(&dir, &main, 15)?;
    chain.offer(main.after(15), FAR).checked()?;
    let candidates = side.after(18);
    let (first, rest) = candidates.split_first().checked()?;
    assert!(matches!(chain.offer(std::slice::from_ref(first), FAR).checked()?.outcome, Outcome::Side { .. }));
    chain.set_max_reorg(2);
    assert_eq!(chain.offer(rest, FAR).checked()?.outcome, Outcome::TooDeep { depth: 3 });
    assert_eq!(chain.tip().hash, hash_bytes(main.tip()));
    Ok(())
}

/// K202: a point a wallet makes from a chain that began at the program's
/// point carries that point in its history - through any number of such
/// points - and the proof of the program's point is checked for it as for
/// the point itself; a point without that path, or with a spoiled one, is
/// refused as another point. (The filler headers of a test chain have no
/// proof of work, so the proof itself fails here at the same place each
/// time; that it passes for a later point of mainnet is the test in
/// `baked.rs`.)
#[test]
fn a_point_made_later_carries_the_proof_of_the_programs_point() -> TestResult {
    use fly_chain_headers::proof::{self, History, Refused};
    Net::Automated.enter();
    let mut main = TestChain::new();
    main.mine(160, 60);
    let all = main.headers.clone();
    let at = |h: u64| all.get(usize::try_from(h).ok()?).cloned();
    let made = proof::build(&at, 60, Net::Automated, proof::POINTS).checked()?;
    let raw = proof::write(&made, Net::Automated).checked()?;
    let record = main.record(60);
    let start = checkpoint::check(&record, Net::Automated).checked()?;
    assert_eq!(start.claimed_origin_height(), 60, "a point that names none follows itself");
    let as_itself = proof::check_for(&start, &raw);
    assert!(matches!(as_itself, History::Refused(Refused::Sample(..))), "{as_itself:?}");

    let t = Temp::new("k202")?;
    let (mut chain, _) = HeaderChain::open(&t.0, Net::Automated, &record).checked()?;
    chain.offer(main.after(60), FAR).checked()?;
    assert_eq!(chain.tip().height, main.tip().height);
    let later = chain.record_at(120, 1).checked()?.checked()?;
    let second = checkpoint::check(&later, Net::Automated).checked()?;
    assert_eq!(second.claimed_origin_height(), 60);
    assert!(fly_chain_headers::proof::includes_tracked(&second, &start.anchor));
    assert!(!fly_chain_headers::proof::includes_tracked(&second, &start.prev));
    assert_eq!(proof::check_for(&second, &raw), as_itself, "checked as the point itself");

    // a point made from a chain that began at the later point still carries it
    let t2 = Temp::new("k202-on")?;
    let (mut on, _) = HeaderChain::open(&t2.0, Net::Automated, &later).checked()?;
    on.offer(main.after(120), FAR).checked()?;
    let third = checkpoint::check(&on.record_at(150, 1).checked()?.checked()?, Net::Automated).checked()?;
    assert_eq!(third.claimed_origin_height(), 60);
    assert_eq!(proof::check_for(&third, &raw), as_itself);

    // the same header without the path is a point of its own
    let plain = checkpoint::check(&main.record(120), Net::Automated).checked()?;
    assert_eq!(plain.claimed_origin_height(), 120);
    assert_eq!(proof::check_for(&plain, &raw), History::Refused(Refused::Point));
    // a spoiled path, and a path that names another height, are not taken
    for k in 0..(*(*serde_json::from_slice::<Value>(&later).checked()?.get("base").checked()?).get("path").checked()?).as_array().checked()?.len() {
        let mut value: Value = serde_json::from_slice(&later).checked()?;
        *value.get_mut("base").checked()?.get_mut("path").checked()?.get_mut(k).checked()? = json!(vec![7u8; 32]);
        if let Ok(spoiled) = checkpoint::check(&serde_json::to_vec(&value).checked()?, Net::Automated) {
            assert_eq!(proof::check_for(&spoiled, &raw), History::Refused(Refused::Point), "{k}");
        }
    }
    for height in [59u64, 61, 119] {
        let mut value: Value = serde_json::from_slice(&later).checked()?;
        *value.get_mut("base").checked()?.get_mut("height").checked()? = json!(height);
        if let Ok(moved) = checkpoint::check(&serde_json::to_vec(&value).checked()?, Net::Automated) {
            assert_eq!(proof::check_for(&moved, &raw), History::Refused(Refused::Point), "{height}");
        }
    }
    // a path longer than any range has, or a height not below the point, is refused with the record
    let mut value: Value = serde_json::from_slice(&later).checked()?;
    *value.get_mut("base").checked()?.get_mut("path").checked()? = json!(vec![vec![1u8; 32]; 65]);
    assert!(checkpoint::check(&serde_json::to_vec(&value).checked()?, Net::Automated).is_err());
    let mut value: Value = serde_json::from_slice(&later).checked()?;
    *value.get_mut("base").checked()?.get_mut("height").checked()? = json!(120);
    assert!(checkpoint::check(&serde_json::to_vec(&value).checked()?, Net::Automated).is_err());
    // an unknown field in it is refused
    let mut value: Value = serde_json::from_slice(&later).checked()?;
    let base = value.get_mut("base").checked()?.as_object_mut().checked()?;
    base.insert("more".to_string(), json!(1));
    assert!(checkpoint::check(&serde_json::to_vec(&value).checked()?, Net::Automated).is_err());
    Ok(())
}
