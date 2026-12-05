use gpu_point::{
    pack,
    resume::{pack_point, VerifiedPoint},
    store::Store,
};
use std::{env, error::Error, fs, io::Write, path::PathBuf};

struct Fixture {
    journal: Vec<u8>,
    receipt: Vec<u8>,
    context: Vec<u8>,
}

#[cfg(windows)]
#[test]
#[ignore = "uses the offline 40- and 20480-block receipts and header 41"]
fn interrupted_reimport_keeps_both_generations_and_the_advanced_anchor(
) -> Result<(), Box<dyn Error>> {
    use std::os::windows::fs::OpenOptionsExt;
    let source = PathBuf::from(env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?);
    let early = fs::read(&source)?;
    let later_path = PathBuf::from(env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?);
    let later = fs::read(&later_path)?;
    let header = fs::read(env::var_os("GPU_POINT_NEXT_HEADER").ok_or("GPU_POINT_NEXT_HEADER")?)?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let now = 2_000_000_000;
    let mut store = Store::open(root)?;
    store.import_file(&source, now)?;
    store.anchor(now)?.append(&header, now)?;
    let snapshot = || {
        [
            "point-a.gspoint",
            "point-b.gspoint",
            "anchor-a.log",
            "anchor-b.log",
        ]
        .iter()
        .map(|name| fs::read(root.join(name)))
        .collect::<std::io::Result<Vec<_>>>()
    };
    let before = snapshot()?;
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("point-a.gspoint"))?;
    assert_eq!(store.anchor(now)?.point().tip().height, 40);
    assert!(store.import_file(&source, now).is_err());
    assert!(store.install_at(&early, now).is_err());
    drop(held);
    assert_eq!(snapshot()?, before);
    drop(store);
    let mut store = Store::open(root)?;
    assert_eq!(store.anchor(now)?.point().tip().height, 41);
    // Allow verification, deny replacement after preparation of the next journal.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(root.join("point-b.gspoint"))?;
    let refused = store.install_at(&later, now).unwrap_err();
    assert!(
        root.join("anchor-b-next.log").is_file(),
        "publication failed before staging: {refused}"
    );
    drop(held);
    assert_eq!(snapshot()?, before);
    drop(store);
    let mut store = Store::open(root)?;
    assert_eq!(store.anchor(now)?.point().tip().height, 41);
    store.import_file(&source, now)?;
    store.install_at(&later, now)?;
    drop(store);
    let mut reopened = Store::open(root)?;
    {
        let mut anchor = reopened.anchor(now)?;
        assert_eq!(anchor.point().tip().height, 20_480);
        let next = later_path.with_file_name("header-20481.bin");
        anchor.append(&fs::read(next)?, now)?;
    }
    drop(reopened);
    assert_eq!(Store::open(root)?.anchor(now)?.point().tip().height, 20_481);
    // A damaged active journal and a busy reserve must report the temporary
    // failure. Releasing the reserve then restores the advanced early anchor.
    fs::write(root.join("anchor-b-next.log"), b"damaged")?;
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("anchor-a.log"))?;
    let mut store = Store::open(root)?;
    assert!(matches!(
        store.anchor(now).err().and_then(|e| e.raw_os_error()),
        Some(32 | 33)
    ));
    drop(held);
    assert_eq!(store.anchor(now)?.point().tip().height, 41);
    Ok(())
}

fn inputs() -> Result<Fixture, Box<dyn Error>> {
    let folder = PathBuf::from(env::var_os("GPU_POINT_REHEARSAL").ok_or("GPU_POINT_REHEARSAL")?);
    let context = PathBuf::from(env::var_os("GPU_POINT_CONTEXT").ok_or("GPU_POINT_CONTEXT")?);
    Ok(Fixture {
        journal: fs::read(folder.join("final.expected"))?,
        receipt: fs::read(folder.join("final.receipt"))?,
        context: fs::read(context)?,
    })
}

#[test]
#[ignore = "uses a locally reproduced Mainnet receipt and resume context"]
fn verifies_context_and_loads_reserve_after_active_damage() -> Result<(), Box<dyn Error>> {
    let input = inputs()?;
    let proof = pack(&input.journal, &input.receipt)?;
    let point = pack_point(&proof, &input.context)?;
    let checked = VerifiedPoint::open(&point)?;
    assert_eq!(checked.endpoint().height(), 40);
    assert_eq!(checked.tip().height, 40);

    let mut damaged = point.clone();
    let last = damaged.last_mut().ok_or("empty GPU point")?;
    *last ^= 1;
    assert!(VerifiedPoint::open(&damaged).is_err());

    let directory = tempfile::tempdir()?;
    let mut store = Store::open(directory.path())?;
    assert!(Store::open(directory.path()).is_err());
    store.install(&point)?;
    fs::write(directory.path().join("point-a.gspoint"), &damaged)?;
    assert_eq!(store.active()?.endpoint().height(), 40);
    assert!(store.install(&damaged).is_err());
    assert_eq!(fs::read(directory.path().join("point-b.gspoint"))?, point);
    store.install(&point)?;
    assert_eq!(fs::read(directory.path().join("point-a.gspoint"))?, point);
    Ok(())
}

#[test]
#[ignore = "uses a locally reproduced Mainnet receipt and a checked successor"]
fn advances_the_local_anchor_only_after_grin_consensus() -> Result<(), Box<dyn Error>> {
    let input = inputs()?;
    let bytes = pack_point(&pack(&input.journal, &input.receipt)?, &input.context)?;
    let mut point = VerifiedPoint::open(&bytes)?;
    let header = fs::read(env::var_os("GPU_POINT_NEXT_HEADER").ok_or("GPU_POINT_NEXT_HEADER")?)?;
    let second =
        fs::read(env::var_os("GPU_POINT_SECOND_HEADER").ok_or("GPU_POINT_SECOND_HEADER")?)?;
    let mut bad = header.clone();
    bad[50] ^= 1;
    assert!(point.append(&bad, 2_000_000_000).is_err());
    assert_eq!(point.tip().height, 40);
    point.append(&header, 2_000_000_000)?;
    assert_eq!(point.tip().height, 41);
    assert!(point.tip().total_difficulty().to_num() > point.endpoint().total_work());
    assert!(point.append(&header, 2_000_000_000).is_err());
    assert_eq!(point.tip().height, 41);

    let directory = tempfile::tempdir()?;
    let mut store = Store::open(directory.path())?;
    store.install(&bytes)?;
    {
        let mut anchor = store.anchor(2_000_000_000)?;
        assert!(anchor.append(&bad, 2_000_000_000).is_err());
        assert!(anchor
            .append_batch([header.as_slice(), header.as_slice()], 2_000_000_000)
            .is_err());
        assert_eq!(anchor.point().tip().height, 40);
        anchor.append(&header, 2_000_000_000)?;
        assert!(!anchor.consider_branch([header.as_slice()], 2_000_000_000)?);
        assert_eq!(anchor.point().tip().height, 41);
        assert!(anchor.consider_branch([header.as_slice(), second.as_slice()], 2_000_000_000)?);
        assert_eq!(anchor.point().tip().height, 42);
        assert!(anchor
            .stage_chain(directory.path(), anchor.point().tip(), 2_000_000_000)?
            .is_none());
        assert_eq!(anchor.point().tip().height, 42);
    }
    drop(store);
    let log = directory.path().join("anchor-a.log");
    let clean_len = fs::metadata(&log)?.len();
    fs::OpenOptions::new()
        .append(true)
        .open(&log)?
        .write_all(&[1])?;
    let mut reopened = Store::open(directory.path())?;
    assert_eq!(reopened.anchor(2_000_000_000)?.point().tip().height, 42);
    assert_eq!(fs::metadata(log)?.len(), clean_len);
    Ok(())
}

#[test]
#[ignore = "uses a locally reproduced Mainnet receipt and a checked successor"]
fn recovers_the_reserve_journal_and_defers_future_points() -> Result<(), Box<dyn Error>> {
    let input = inputs()?;
    let bytes = pack_point(&pack(&input.journal, &input.receipt)?, &input.context)?;
    let header = fs::read(env::var_os("GPU_POINT_NEXT_HEADER").ok_or("GPU_POINT_NEXT_HEADER")?)?;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut store = Store::open(root)?;
    let error = store.install_at(&bytes, 0).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert!(!root.join("point-a.gspoint").exists());
    let now = 2_000_000_000;
    store.install_at(&bytes, now)?;
    fs::write(root.join("anchor-a.log"), b"damaged journal")?;
    store.anchor(now)?.append(&header, now)?;
    assert_eq!(store.anchor(now)?.point().tip().height, 41);
    fs::remove_file(root.join("anchor-a.log"))?;
    assert_eq!(store.anchor(now)?.point().tip().height, 41);
    drop(store);
    assert_eq!(Store::open(root)?.anchor(now)?.point().tip().height, 41);
    Ok(())
}

#[test]
#[ignore = "uses the 40- and 20480-block receipts and the archived public suffix"]
fn installing_a_point_compares_work_against_the_verified_suffix() -> Result<(), Box<dyn Error>> {
    let input = inputs()?;
    let early = pack_point(&pack(&input.journal, &input.receipt)?, &input.context)?;
    let newer = fs::read(env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?)?;
    assert_eq!(VerifiedPoint::open(&newer)?.tip().height, 20_480);
    let tail = fs::read(env::var_os("GPU_POINT_PUBLIC_TAIL").ok_or("GPU_POINT_PUBLIC_TAIL")?)?;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let mut store = Store::open(root)?;
    let now = 2_000_000_000;
    store.install_at(&early, now)?;
    fs::OpenOptions::new()
        .append(true)
        .open(root.join("anchor-a.log"))?
        .write_all(&tail)?;
    assert_eq!(store.anchor(now)?.point().tip().height, 20_481);
    let error = store.install_at(&newer, now).unwrap_err();
    assert!(error
        .to_string()
        .contains("less work than the verified anchor"));
    assert_eq!(fs::read(root.join("point-b.gspoint"))?, early);

    let fresh = tempfile::tempdir()?;
    let mut store = Store::open(fresh.path())?;
    store.install_at(&early, now)?;
    store.install_at(&newer, now)?;
    assert_eq!(store.anchor(now)?.point().tip().height, 20_480);
    assert_eq!(fs::read(fresh.path().join("point-a.gspoint"))?, early);
    Ok(())
}
