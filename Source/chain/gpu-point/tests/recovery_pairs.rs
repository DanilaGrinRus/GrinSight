use gpu_point::store::Store;
use std::{
    env,
    error::Error,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

const NOW: u64 = 2_000_000_000;
const PAIR_FILES: [&str; 6] = [
    "point-a.gspoint",
    "point-b.gspoint",
    "anchor-a.log",
    "anchor-b.log",
    "anchor-a-next.log",
    "anchor-b-next.log",
];

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn fixture(key: &str) -> TestResult<PathBuf> {
    Ok(env::var_os(key).ok_or(key.to_owned())?.into())
}

fn reopened_tip(root: &Path) -> TestResult<u64> {
    Ok(Store::open(root)?.into_anchor(NOW)?.point().tip().height)
}

fn pairs(root: &Path) -> io::Result<Vec<Option<Vec<u8>>>> {
    PAIR_FILES
        .iter()
        .map(|name| match fs::read(root.join(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        })
        .collect()
}

// With only the reserve slot readable, opening a fresh Store must find the
// reserve's own journal. Moving aside the proof also works on Unix.
fn tip_using_reserve(root: &Path, other_proof: &str) -> TestResult<u64> {
    let other = root.join(other_proof);
    let saved = root.join("temporarily-offline.gspoint");
    fs::rename(&other, &saved)?;
    let tip = reopened_tip(root);
    fs::rename(saved, other)?;
    tip
}

#[test]
#[ignore = "uses the offline public receipts and the saved suffix up to block 20481"]
fn reimporting_an_advanced_old_base_preserves_the_newer_reserve() -> TestResult {
    let source = fixture("GPU_POINT_FIXTURE")?;
    let newer = fs::read(fixture("GPU_POINT_NEWER")?)?;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut store = Store::open(root)?;
    store.import_file(&source, NOW)?;
    store.install_at(&newer, NOW)?;
    let mut log = OpenOptions::new()
        .append(true)
        .open(root.join("anchor-a.log"))?;
    io::copy(
        &mut File::open(fixture("GPU_POINT_PUBLIC_TAIL")?)?,
        &mut log,
    )?;
    log.sync_all()?;
    drop(log);
    assert_eq!(store.anchor(NOW)?.point().tip().height, 20_481);
    let before = pairs(root)?;
    store.import_file(&source, NOW)?;
    drop(store);
    assert!(
        before == pairs(root)?,
        "repeat import changed the stored generations"
    );
    assert_eq!(reopened_tip(root)?, 20_481);
    assert_eq!(tip_using_reserve(root, "point-a.gspoint")?, 20_480);
    assert_eq!(reopened_tip(root)?, 20_481);
    Ok(())
}

#[test]
#[ignore = "uses the offline public receipts and header 41"]
fn reinstalling_the_newer_base_preserves_the_older_reserve_suffix() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let newer = fs::read(fixture("GPU_POINT_NEWER")?)?;
    let mut store = Store::open(root)?;
    store.import_file(&fixture("GPU_POINT_FIXTURE")?, NOW)?;
    store
        .anchor(NOW)?
        .append(&fs::read(fixture("GPU_POINT_NEXT_HEADER")?)?, NOW)?;
    store.install_at(&newer, NOW)?;
    let before = pairs(root)?;
    store.install_at(&newer, NOW)?;
    drop(store);
    assert!(
        before == pairs(root)?,
        "repeat install changed the stored generations"
    );
    assert_eq!(reopened_tip(root)?, 20_480);
    assert_eq!(tip_using_reserve(root, "point-b.gspoint")?, 41);
    assert_eq!(reopened_tip(root)?, 20_480);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the offline public receipts and Windows file sharing"]
fn locking_an_unpublished_journal_keeps_the_live_suffix_accessible() -> TestResult {
    use std::os::windows::fs::OpenOptionsExt;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut store = Store::open(root)?;
    store.import_file(&fixture("GPU_POINT_FIXTURE")?, NOW)?;
    let no_replace = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(root.join("point-b.gspoint"))?;
    assert!(store
        .install_at(&fs::read(fixture("GPU_POINT_NEWER")?)?, NOW)
        .is_err());
    drop(no_replace);
    let inactive = root.join("anchor-b-next.log");
    assert!(inactive.is_file());
    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("point-a.gspoint"))?;
    store
        .anchor(NOW)?
        .append(&fs::read(fixture("GPU_POINT_NEXT_HEADER")?)?, NOW)?;
    drop(held);
    drop(store);
    let before = pairs(root)?;
    assert_eq!(reopened_tip(root)?, 41);
    let held = OpenOptions::new().read(true).share_mode(0).open(inactive)?;
    assert_eq!(reopened_tip(root)?, 41);
    // On startup the owner may still have the original input alongside the store.
    let anchor = Store::open(root)?.into_imported_anchor(&fixture("GPU_POINT_FIXTURE")?, NOW)?;
    assert_eq!(anchor.point().tip().height, 41);
    drop(anchor);
    drop(held);
    assert_eq!(reopened_tip(root)?, 41);
    assert!(
        before == pairs(root)?,
        "opening a readable pair changed the stored generations"
    );
    Ok(())
}

#[test]
#[ignore = "uses the offline receipts and the first header after the newer receipt"]
fn repeating_the_surviving_receipt_preserves_the_orphaned_journal() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let early = fixture("GPU_POINT_FIXTURE")?;
    let later = fixture("GPU_POINT_NEWER")?;
    let header = fs::read(later.with_file_name("header-20481.bin"))?;
    let mut store = Store::open(root)?;
    store.import_file(&early, NOW)?;
    store.import_file(&later, NOW)?;
    store.anchor(NOW)?.append(&header, NOW)?;
    drop(store);

    let original = fs::read(root.join("anchor-b-next.log"))?;
    fs::remove_file(root.join("point-b.gspoint"))?;
    assert_eq!(reopened_tip(root)?, 40);
    Store::open(root)?.import_file(&early, NOW)?;
    assert!(contains_original(root, &original)?);
    assert_eq!(reopened_tip(root)?, 40);
    Store::open(root)?.import_file(&later, NOW)?;
    assert_eq!(reopened_tip(root)?, 20_481);
    assert_eq!(tip_using_reserve(root, "point-b.gspoint")?, 40);
    Ok(())
}

#[test]
#[ignore = "uses the offline receipts and the verified public suffix up to block 20481"]
fn restoring_the_missing_older_receipt_uses_its_verified_suffix() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let early = fixture("GPU_POINT_FIXTURE")?;
    let later = fixture("GPU_POINT_NEWER")?;
    let mut store = Store::open(root)?;
    store.import_file(&early, NOW)?;
    store.import_file(&later, NOW)?;
    drop(store);

    let path = root.join("anchor-a.log");
    let mut log = OpenOptions::new().append(true).open(&path)?;
    io::copy(
        &mut File::open(fixture("GPU_POINT_PUBLIC_TAIL")?)?,
        &mut log,
    )?;
    log.sync_all()?;
    drop(log);
    assert_eq!(reopened_tip(root)?, 20_481);
    let original = fs::read(&path)?;
    fs::remove_file(root.join("point-a.gspoint"))?;
    assert_eq!(reopened_tip(root)?, 20_480);
    let recovered = Store::open(root)?.into_imported_anchor(&early, NOW)?;
    assert_eq!(recovered.point().tip().height, 20_481);
    drop(recovered);
    assert_eq!(reopened_tip(root)?, 20_481);
    assert!(fs::read(&path)? == original);
    assert_eq!(tip_using_reserve(root, "point-a.gspoint")?, 20_480);
    Ok(())
}

#[test]
#[ignore = "uses the offline receipts and the first header after the newer receipt"]
fn losing_both_receipts_preserves_the_journals_until_each_original_returns() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let early = fixture("GPU_POINT_FIXTURE")?;
    let later = fixture("GPU_POINT_NEWER")?;
    let mut store = Store::open(root)?;
    store.import_file(&early, NOW)?;
    store
        .anchor(NOW)?
        .append(&fs::read(fixture("GPU_POINT_NEXT_HEADER")?)?, NOW)?;
    store.import_file(&later, NOW)?;
    store
        .anchor(NOW)?
        .append(&fs::read(later.with_file_name("header-20481.bin"))?, NOW)?;
    drop(store);

    fs::remove_file(root.join("point-a.gspoint"))?;
    fs::remove_file(root.join("point-b.gspoint"))?;
    assert!(reopened_tip(root).is_err());
    Store::open(root)?.import_file(&early, NOW)?;
    assert_eq!(reopened_tip(root)?, 41);
    Store::open(root)?.import_file(&later, NOW)?;
    assert_eq!(reopened_tip(root)?, 20_481);
    assert_eq!(tip_using_reserve(root, "point-b.gspoint")?, 41);
    Ok(())
}

#[test]
#[ignore = "uses the offline receipt and header 41"]
fn restoring_a_matching_journal_preserves_an_unrelated_unpublished_bank() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let receipt = fixture("GPU_POINT_FIXTURE")?;
    Store::open(root)?.import_file(&receipt, NOW)?;
    fs::rename(root.join("point-a.gspoint"), root.join("held.gspoint"))?;
    Store::open(root)?
        .anchor(NOW)?
        .append(&fs::read(fixture("GPU_POINT_NEXT_HEADER")?)?, NOW)?;
    fs::rename(root.join("held.gspoint"), root.join("point-a.gspoint"))?;
    fs::remove_file(root.join("point-b.gspoint"))?;
    let inactive = root.join("anchor-b-next.log");
    fs::write(&inactive, b"unpublished bank")?;
    assert_eq!(reopened_tip(root)?, 40);
    Store::open(root)?.import_file(&receipt, NOW)?;
    assert_eq!(reopened_tip(root)?, 41);
    assert_eq!(fs::read(inactive)?, b"unpublished bank");
    Ok(())
}

// Recovery can leave the damaged journal in place or retain it under another
// name. Compare the original bytes in either case.
fn contains_original(dir: &Path, original: &[u8]) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() && contains_original(&entry.path(), original)? {
            return Ok(true);
        }
        if ty.is_file()
            && entry.metadata()?.len() == original.len() as u64
            && fs::read(entry.path())? == original
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[test]
#[ignore = "uses the offline public receipt and header 41"]
fn reimport_preserves_both_damaged_prologues_and_reopens_at_the_proof() -> TestResult {
    let source = fixture("GPU_POINT_FIXTURE")?;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut store = Store::open(root)?;
    store.import_file(&source, NOW)?;
    let mut originals = Vec::new();
    for (name, length) in [("anchor-a.log", 4), ("anchor-b.log", 5)] {
        let path = root.join(name);
        OpenOptions::new()
            .write(true)
            .open(&path)?
            .set_len(length)?;
        originals.push(fs::read(path)?);
    }
    // One destination is already occupied by an interrupted publication.
    // Repair must preserve those bytes too; the other slot has a free bank.
    let stale = b"previous incomplete journal";
    fs::write(root.join("anchor-b-next.log"), stale)?;
    originals.push(stale.to_vec());
    store.import_file(&source, NOW)?;
    drop(store);
    assert_eq!(reopened_tip(root)?, 40);
    let mut store = Store::open(root)?;
    store
        .anchor(NOW)?
        .append(&fs::read(fixture("GPU_POINT_NEXT_HEADER")?)?, NOW)?;
    drop(store);
    assert_eq!(reopened_tip(root)?, 41);
    for original in &originals {
        assert!(
            contains_original(root, original)?,
            "lost a damaged prologue"
        );
    }
    Ok(())
}
