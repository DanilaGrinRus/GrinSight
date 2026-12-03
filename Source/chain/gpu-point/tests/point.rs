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
    let store = Store::open(directory.path())?;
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
        anchor.append(&header, 2_000_000_000)?;
        assert!(!anchor.consider_branch([header.as_slice()], 2_000_000_000)?);
        assert_eq!(anchor.point().tip().height, 41);
        assert!(anchor.consider_branch([header.as_slice(), second.as_slice()], 2_000_000_000)?);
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
