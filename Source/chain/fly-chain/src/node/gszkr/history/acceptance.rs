use super::*;
use crate::node::{checkpoints::publish_receipts, zerorisk};
use std::{fs, path::Path};

const NOW: u64 = 2_000_000_000;

fn kit(root: &Path, dir: &str, height: u64) -> [Vec<u8>; 4] {
    let stem = root
        .join(dir)
        .join(height.to_string())
        .join(format!("GrinSight-Mainnet-{height}"));
    ["gsz", "gskpoint", "gsk51", "gsrpoint"].map(|ext| fs::read(stem.with_extension(ext)).unwrap())
}

#[test]
#[ignore = "public examples from GSZKR_046_KIT"]
fn gszkr_046_mixed_and_incomplete_sets_are_never_selected() -> io::Result<()> {
    let kit_root = PathBuf::from(std::env::var_os("GSZKR_046_KIT").unwrap());
    let h = gpu_point::CUT_HEIGHT;
    let full = kit(&kit_root, "points", h);
    let next = kit(&kit_root, "points", h + 1);
    let old = kit(&kit_root, "negative", h);
    let verify = |[a, b, c, d]: &[Vec<u8>; 4]| super::super::verify_bundle(a, b, c, d, NOW);
    for files in [&old, &kit(&kit_root, "negative", 4_149_902)] {
        assert!(verify(files).is_err());
    }
    let root = tempfile::tempdir()?;
    let (pair, candidate) = verify(&full).map_err(io::Error::other)?;
    let selected = super::super::vault::prepare_bundle(root.path(), pair.clone(), &candidate)?;
    selected.commit()?;
    selected.mirror()?;
    for i in 0..4 {
        let mut mixed = full.clone();
        mixed[i] = if i == 0 || i == 2 {
            old[i].clone()
        } else {
            next[i].clone()
        };
        assert!(verify(&mixed).is_err(), "mixed file {i}");
        mixed[i].clear();
        assert!(verify(&mixed).is_err(), "missing file {i}");
        mixed[i] = full[i].clone();
        mixed[i].pop();
        assert!(verify(&mixed).is_err(), "truncated file {i}");
        mixed[i] = full[i].clone();
        mixed[i].push(0);
        assert!(verify(&mixed).is_err(), "oversized file {i}");
    }
    let (live, range) = super::super::vault::restore(root.path(), NOW)?;
    assert_eq!(live.export_history(), pair.export_history());
    assert_eq!(range.unwrap().raw(), candidate.raw());
    Ok(())
}

#[test]
fn full_import_and_export_preserve_private_origin_and_all_four_proofs() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let root = profile.path();
    // Ordinary profile bootstrap. Only the user import requires kernel history.
    fs::create_dir(root.join("zerorisk-required-v1"))?;
    fs::create_dir(root.join("gpu-point"))?;
    let (m3, m51) = (zerorisk::RELEASE_RECEIPT, zerorisk::RELEASE_HISTORY);
    let (m5, m6) = (
        zerorisk::RELEASE_KERNELS,
        &include_bytes!("../../GrinSight-Mainnet-4149868.gsrpoint")[..],
    );
    let stem = folder.path().join("main");
    let [a, b, c, d] = ["gsz", "gskpoint", "gsk51", "gsrpoint"].map(|s| stem.with_extension(s));
    let export = |ready| {
        publish_receipts(
            root,
            &a,
            m3,
            Some((&c, m51)),
            Some((&d, m6)),
            Some((&b, m5)),
            || {
                if ready {
                    Ok(())
                } else {
                    Err(io::Error::other("stale"))
                }
            },
        )
    };
    assert!(export(false).is_err());
    assert_eq!(fs::read_dir(folder.path())?.count(), 0);
    export(true)?;
    assert!(export(true).is_err());
    let load = || {
        Full {
            m5: b.clone(),
            m6: d.clone(),
            expected: hashes(m5, m6),
        }
        .stage(root, &a, &c, hashes(m3, m51), NOW)
    };
    let Checked { staged, range } = load()?;
    assert_eq!(range.unwrap().raw(), m6);
    staged.commit(root)?;
    fs::write(&d, b"changed")?;
    assert!(load().is_err());
    let reopened = History::load(root, NOW);
    let pair = reopened.pair().unwrap();
    assert_eq!(pair.export_bytes(), (m3, m5));
    assert_eq!(pair.export_history(), Some((m3, m51)));
    assert_eq!(
        zerorisk::history::manual_range(root, pair)?
            .as_ref()
            .map(|point| point.raw()),
        Some(m6)
    );
    assert!(!zerorisk::history::public_origin(root)?);
    Ok(())
}
