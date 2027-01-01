//! The points here are real Mainnet parts without a proof (`testkit`). They
//! show what the wallet does with a point, not that an honest one is taken.
use super::*;
use base_point::testkit::{open_unproved, unproved_file};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn block() -> BlockHeader {
    open_unproved(&unproved_file(0)).expect("the parts agree").header().clone()
}

fn date(header: &BlockHeader) -> u64 {
    u64::try_from(header.timestamp.timestamp()).expect("a date after 1970")
}

fn has(header: &BlockHeader) -> impl Fn(u64) -> io::Result<Own> + '_ {
    |height| {
        Ok(if height == header.height { Own::Header(Box::new(header.clone())) } else { Own::NotYet })
    }
}

fn not_yet(_: u64) -> io::Result<Own> {
    Ok(Own::NotYet)
}

fn files(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root.join(DIR))
        .map(|dir| dir.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

fn open(root: &Path) -> io::Result<Base> {
    Base::load_with(root, None, open_unproved)
}

#[test]
fn a_file_without_a_proof_never_reaches_the_disk() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let mut base = Base::load(root.path(), None)?;
    for file in [unproved_file(0), b"GRINPT1\0 of RISC Zero 3.1.0".to_vec(), Vec::new()] {
        assert!(matches!(base.offer(&file, None, has(&header), now), Err(NotTaken::Refused(_))));
    }
    assert!(matches!(base.offer(&unproved_file(0), None, has(&header), now), Err(NotTaken::Refused(Refused::Proof))));
    assert!(base.in_force(has(&header), now)?.is_none());
    assert!(!root.path().join(DIR).exists());
    Ok(())
}

#[test]
fn a_point_waits_for_the_chain_of_the_wallet_and_only_then_is_in_force() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let mut base = open(root.path())?;
    assert_eq!(base.offer(&unproved_file(0), None, not_yet, now).map_err(|e| format!("{e:?}"))?, Place::WaitingHeaders);
    assert!(base.in_force(not_yet, now)?.is_none());
    // the same after a restart, and nothing changes by asking twice
    drop(base);
    let mut base = open(root.path())?;
    assert!(matches!(base.waiting(not_yet, now)?, Some((_, Place::WaitingHeaders))));
    assert_eq!(base.offer(&unproved_file(0), None, not_yet, now).map_err(|e| format!("{e:?}"))?, Place::WaitingHeaders);
    assert_eq!(files(root.path()).len(), 1);
    assert!(base.in_force(has(&header), now)?.is_some());
    assert!(base.waiting(has(&header), now)?.is_none());
    // a chain that begins above the point has nothing to compare it with
    let below = |_: u64| Ok(Own::Below);
    assert!(base.in_force(below, now)?.is_none());
    assert!(matches!(base.waiting(below, now)?, Some((_, Place::BelowStart))));
    Ok(())
}

#[test]
fn the_same_height_on_another_branch_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let mut other = header.clone();
    other.output_root = other.kernel_root;
    let mut base = open(root.path())?;
    assert!(matches!(base.offer(&unproved_file(0), None, has(&other), now), Err(NotTaken::OtherBranch)));
    assert!(files(root.path()).is_empty());
    // taken on its own branch, out of force on the other, and back
    base.offer(&unproved_file(0), None, has(&header), now).map_err(|e| format!("{e:?}"))?;
    assert!(base.in_force(has(&other), now)?.is_none());
    assert!(matches!(base.waiting(has(&other), now)?, Some((_, Place::OtherBranch))));
    assert!(base.in_force(has(&header), now)?.is_some());
    assert_eq!(files(root.path()).len(), 1);
    Ok(())
}

#[test]
fn a_description_that_differs_from_the_receipt_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let point = open_unproved(&unproved_file(0))?;
    let right = (point.height(), point.hash(), point.work());
    let mut base = open(root.path())?;
    for wrong in [(right.0 + 1, right.1, right.2), (right.0, [0; 32], right.2), (right.0, right.1, right.2 + 1)] {
        assert!(matches!(base.offer(&unproved_file(0), Some(wrong), has(&header), now), Err(NotTaken::Described)));
    }
    assert!(files(root.path()).is_empty());
    assert_eq!(base.offer(&unproved_file(0), Some(right), has(&header), now).map_err(|e| format!("{e:?}"))?, Place::InForce);
    Ok(())
}

#[test]
fn a_block_from_the_future_waits_for_its_time() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, time) = (block(), date(&block()));
    let mut base = open(root.path())?;
    let early = time - 301;
    assert_eq!(base.offer(&unproved_file(0), None, has(&header), early).map_err(|e| format!("{e:?}"))?, Place::AheadOfClock);
    assert!(base.in_force(has(&header), early)?.is_none());
    assert!(base.in_force(has(&header), time - 300)?.is_some());
    Ok(())
}

#[test]
fn only_more_work_replaces_the_point_in_force() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let mut base = open(root.path())?;
    base.offer(&unproved_file(0), None, has(&header), now).map_err(|e| format!("{e:?}"))?;
    let before = files(root.path());
    assert!(matches!(base.offer(&unproved_file(1), None, has(&header), now), Err(NotTaken::NotBetter)));
    assert_eq!(files(root.path()), before);
    // while none is in force, several may wait; no more than KEEP stay
    let root = tempfile::tempdir()?;
    let mut base = open(root.path())?;
    for mark in 0..6 {
        base.offer(&unproved_file(mark), None, not_yet, now).map_err(|e| format!("{e:?}"))?;
        let name = format!("{}{SUFFIX}", open_unproved(&unproved_file(mark))?.digest().to_hex());
        assert!(files(root.path()).contains(&name), "the newest stays");
        assert!(files(root.path()).len() <= KEEP);
        assert_eq!(files(root.path()).len(), base.held.len());
    }
    Ok(())
}

#[test]
fn a_damaged_file_is_left_alone_and_the_built_in_point_still_serves() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let mut base = open(root.path())?;
    base.offer(&unproved_file(1), None, has(&header), now).map_err(|e| format!("{e:?}"))?;
    let name = files(root.path()).pop().ok_or("no file")?;
    let path = root.path().join(DIR).join(&name);
    let mut bytes = fs::read(&path)?;
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&path, &bytes)?;
    // a write that was cut off before its last step leaves another name
    fs::write(root.path().join(DIR).join(".tmpAbC123"), b"half")?;
    fs::write(root.path().join(DIR).join("empty.gszkr"), b"")?;

    let base = open(root.path())?;
    assert_eq!(base.damaged, 2);
    assert!(base.in_force(has(&header), now)?.is_none());
    assert_eq!(fs::read(&path)?, bytes);

    let built_in = unproved_file(0);
    let mut base = Base::load_with(root.path(), Some(&built_in), open_unproved)?;
    assert!(base.in_force(has(&header), now)?.is_some());
    // the built-in one is not on the disk and is never dropped
    assert!(matches!(base.offer(&unproved_file(1), None, has(&header), now), Err(NotTaken::NotBetter)));
    Ok(())
}

#[test]
fn a_point_that_contradicts_the_coins_is_put_aside_for_good() -> TestResult {
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    let built_in = unproved_file(0);
    let load = || Base::load_with(root.path(), Some(&built_in), open_unproved);
    let own = open_unproved(&unproved_file(1))?.digest();
    let mut base = open(root.path())?;
    base.offer(&unproved_file(1), None, has(&header), now).map_err(|e| format!("{e:?}"))?;
    drop(base);
    let mut base = load()?;
    assert!(!base.put_aside(&open_unproved(&built_in)?.digest()), "nothing stands behind the built-in one");
    assert!(base.put_aside(&own) && !base.put_aside(&own));
    for base in [base, load()?] {
        assert_eq!(base.in_force(has(&header), now)?.map(Boundary::digest), Some(open_unproved(&built_in)?.digest()));
        assert!(base.digests().contains(&own), "no source brings it again");
        assert_eq!((base.held.len(), base.damaged), (1, 0));
    }
    // without the built-in one the owner may bring it once more
    let mut base = open(root.path())?;
    assert!(base.in_force(has(&header), now)?.is_none());
    assert_eq!(base.offer(&unproved_file(1), None, has(&header), now).map_err(|e| format!("{e:?}"))?, Place::InForce);
    Ok(())
}

#[test]
fn a_folder_that_cannot_be_read_does_not_take_the_built_in_point_away() -> TestResult {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join(DIR), b"a file in the place of the folder")?;
    let built_in = unproved_file(0);
    let base = Base::load_with(root.path(), Some(&built_in), open_unproved)?;
    assert_eq!((base.held.len(), base.damaged), (1, 1));
    // and one entry that is no file does not take the others
    let root = tempfile::tempdir()?;
    let (header, now) = (block(), date(&block()));
    open(root.path())?.offer(&unproved_file(1), None, has(&header), now).map_err(|e| format!("{e:?}"))?;
    fs::create_dir(root.path().join(DIR).join("folder.gszkr"))?;
    assert!(open(root.path())?.in_force(has(&header), now)?.is_some());
    Ok(())
}

#[allow(dead_code)]
#[path = "../../../build.rs"]
mod build;

/// The coins of the quick search: whole, named, and never of a block below the
/// first header, where a wallet could not check it and would search slowly.
#[test]
fn a_build_stops_at_coins_of_a_block_below_the_headers() {
    let folder = tempfile::tempdir().unwrap();
    let start = folder.path().join("main.json");
    fs::write(&start, r#"{"version":1,"height":500,"header_hash":[1]}"#).unwrap();
    let build = || build::coins(folder.path(), &start);
    assert_eq!(build(), Ok(false));
    let put = |height: u64, named: bool| {
        let file = [b"GSOLD001".as_slice(), &height.to_le_bytes(), &[7; 40]].concat();
        let name = Sha256::digest(&file).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        fs::write(folder.path().join("old-coins.bin"), &file).unwrap();
        fs::write(folder.path().join("old-coins.bin.sha256"), if named { name } else { "00".repeat(32) }).unwrap();
    };
    for (height, named, fits) in [(500, true, true), (900, true, true), (499, true, false), (900, false, false)] {
        put(height, named);
        assert_eq!(build().is_ok(), fits, "{height} {named}");
    }
    fs::write(&start, "{}").unwrap();
    put(900, true);
    assert!(build().is_err());
}

#[test]
fn a_release_stops_without_a_whole_named_point() {
    let folder = tempfile::tempdir().unwrap();
    let (file, pin) = (folder.path().join("base.gszkr"), folder.path().join("base.gszkr.sha256"));
    let build = |release| build::point(folder.path(), release);
    assert_eq!(build(false), Ok(false));
    assert!(build(true).unwrap_err().contains("a release needs"));

    let bytes = base_point::testkit::unproved_file(0);
    let name = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    fs::write(&file, &bytes).unwrap();
    // a file without its name stops every build, and so does a name alone
    assert!(build(false).is_err() && build(true).is_err());
    fs::write(&pin, format!("{name}\r\n")).unwrap();
    assert_eq!((build(false), build(true)), (Ok(true), Ok(true)));
    for bad in [String::new(), "00".repeat(32), name.to_uppercase(), format!("{name}  base.gszkr")] {
        fs::write(&pin, bad).unwrap();
        assert!(build(false).is_err() && build(true).is_err());
    }
    fs::write(&pin, &name).unwrap();
    let mut changed = bytes.clone();
    changed[500] ^= 1;
    for bad in [changed, bytes[..bytes.len() - 1].to_vec(), Vec::new()] {
        fs::write(&file, bad).unwrap();
        assert!(build(false).is_err() && build(true).is_err());
    }
    fs::remove_file(&file).unwrap();
    assert!(build(false).is_err() && build(true).is_err());
}

#[test]
fn a_wrong_built_in_point_does_not_stop_the_node() {
    let root = tempfile::tempdir().unwrap();
    let mut base = Base::load_with(root.path(), Some(b"not a point"), open_unproved).unwrap();
    assert_eq!((base.digests().len(), base.damaged), (0, 1));
    let block = block();
    assert_eq!(base.offer(&unproved_file(0), None, has(&block), date(&block)).unwrap(), Place::InForce);
}

#[test]
fn the_built_in_point_passes() {
    let Some(file) = point::BUILT_IN else { return };
    let root = tempfile::tempdir().unwrap();
    let base = Base::load(root.path(), Some(file)).unwrap();
    assert_eq!(base.digests(), [<[u8; 32]>::from(Sha256::digest(file))]);
    // a record above the point would leave a new wallet without it for ever
    let record = fly_chain_headers::baked_point(fly_chain_headers::Net::Main).unwrap().record;
    let start = fly_chain_headers::checkpoint::check(record, fly_chain_headers::Net::Main).unwrap();
    assert!(start.height() < base.heights()[0].unwrap(), "the header record is above the point");
}
