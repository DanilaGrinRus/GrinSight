//! Offline profile migrations. Real proofs, isolated stores, no wallet data.
use super::*;
use std::io::{Read, Seek, SeekFrom, Write};

const FIRST: &[u8] = include_bytes!("../GrinSight-Mainnet-4134220.gsz");
const NOW: u64 = 2_000_000_000;
const RETIRED: &[u8] =
    include_bytes!("../../../tests/fixtures/gszkr-legacy/GrinSight-Mainnet-4149868.gsz");
const RETIRED_HISTORY: &[u8] =
    include_bytes!("../../../tests/fixtures/gszkr-legacy/GrinSight-Mainnet-4149868.gsk51");
const NEXT: &[u8] = include_bytes!("../../../tests/fixtures/gszkr-legacy/header-4149869.bin");

#[test]
fn release_pair_matches_full_verification_and_rechecks_time() -> Result<(), Box<dyn std::error::Error>> {
    Net::Main.enter();
    let base = gpu_point::resume::VerifiedPoint::open(RELEASE_RECEIPT)?;
    let expected = history::embedded(NOW)?;
    let pair = history::release_pair(&base, NOW)?;
    assert_eq!(pair.header(), expected.header());
    assert_eq!(pair.kernels(), expected.kernels());
    assert_eq!(pair.peaks(), expected.peaks());
    assert_eq!(pair.raw_excess(), expected.raw_excess());
    assert_eq!(pair.export_bytes(), expected.export_bytes());
    assert_eq!(pair.export_history(), expected.export_history());
    assert!(matches!(history::release_pair(&base, 0), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn release_pair_refuses_legacy_and_advanced_bases() -> Result<(), Box<dyn std::error::Error>> {
    Net::Main.enter();
    let old = gpu_point::resume::VerifiedPoint::open(OLD_M3)?;
    assert!(history::release_pair(&old, NOW).is_err());
    let mut advanced = gpu_point::resume::VerifiedPoint::open(RELEASE_RECEIPT)?;
    advanced.append(NEXT, NOW)?;
    assert!(pair::release(&advanced));
    assert!(history::release_pair(&advanced, NOW).is_err());
    Ok(())
}

pub(super) fn retained_profile(
    root: &Path,
    nested: bool,
    suffix: bool,
) -> io::Result<std::path::PathBuf> {
    let required = root.join(REQUIRED);
    let storage = root.join(STORE);
    let original = if nested {
        storage.join(PAIRED)
    } else {
        storage
    };
    enroll(&required)?;
    enroll(&required.join(PAIRED))?;
    // Manufacture only the old storage layout. No path in the current
    // verifier accepts the retired image, even during fixture construction.
    let mut store = Store::open(&original)?;
    let mut anchor = store.stage_pair(RELEASE_RECEIPT, None, NOW, |_| true)?;
    if suffix {
        anchor.append(NEXT, NOW)?;
    }
    drop(anchor);
    for bank in ["point-a.gspoint", "point-b.gspoint"] {
        fs::write(original.join(bank), RETIRED)?;
    }
    Ok(original)
}

fn old_history(root: &Path, m3: &[u8], history: &[u8]) -> io::Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let storage = root.join(STORE);
    let mut bytes = (m3.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(m3);
    bytes.extend_from_slice(history);
    let mut pointer = b"GS51AB1\0\x01".to_vec();
    pointer.extend(Sha256::digest(&bytes));
    fs::write(storage.join("m51-b.pair"), &bytes)?;
    fs::write(storage.join("m51-current"), &pointer)?;
    enroll(&storage.join("kernel-history-v1"))?;
    enroll(&root.join(REQUIRED).join("kernel-history-v1"))?;
    Ok(pointer)
}

#[test]
fn retired_release_replays_suffix_before_atomic_switch_and_never_rolls_back() -> io::Result<()> {
    assert!(gpu_point::resume::VerifiedPoint::open(RETIRED).is_err());
    assert!(VerifiedPair::verify_history(RELEASE_RECEIPT, RETIRED_HISTORY, NOW).is_err());
    assert!(migration::previous_release(RETIRED));
    for (nested, suffix) in [(true, false), (false, true)] {
        let profile = tempfile::tempdir()?;
        let root = profile.path();
        let prior = retained_profile(root, nested, suffix)?;
        let original = fs::read(prior.join("anchor-a.log"))?;
        let current = root.join(STORE).join(migration::CURRENT);
        let marker = root.join(REQUIRED).join(migration::CURRENT);
        let end = HEIGHT + u64::from(suffix);
        let interrupted = GpuPoint::load(root, Net::Main, NOW, &mut true, |h| h != end);
        assert!(matches!(interrupted, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted));
        assert!(!current.exists() && !marker.exists());
        assert_eq!(fs::read(prior.join("anchor-a.log"))?, original);
        // Losing the reserve receipt does not invalidate a verified suffix.
        fs::remove_file(prior.join("point-b.gspoint"))?;
        let open = || GpuPoint::open(root, Net::Main, NOW);
        let first = open();
        let tip = first.anchor().unwrap().point().tip().clone();
        assert_eq!(tip.height, end);
        assert!(first.public_basis(root));
        assert_eq!(
            first.pair().unwrap().export_history(),
            Some((RELEASE_RECEIPT, RELEASE_HISTORY))
        );
        assert!(!history::History::load(root, NOW).required());
        assert_eq!(fs::read(current.join("anchor-b.log"))?, original);
        drop(first);
        // Simulate a crash after the atomic directory switch, before the
        // outer enrollment marker was synchronized.
        fs::remove_dir(&marker)?;
        fs::write(current.join("point-a.gspoint"), b"damaged")?;
        fs::remove_file(current.join("m51-b.pair"))?;
        for _ in 0..2 {
            let point = open();
            assert_eq!(point.anchor().unwrap().point().tip(), &tip);
            assert!(marker.is_dir() && point.public_basis(root));
            assert_eq!(fs::read(prior.join("point-a.gspoint"))?, RETIRED);
            assert_eq!(fs::read(prior.join("anchor-a.log"))?, original);
        }
        fs::write(current.join("point-b.gspoint"), b"damaged")?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        fs::rename(&current, root.join("missing-generation"))?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
    }
    Ok(())
}

#[test]
fn invalid_legacy_suffix_is_not_trimmed_or_published() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let prior = retained_profile(root, false, true)?;
    let path = prior.join("anchor-a.log");
    let mut damaged = fs::read(&path)?;
    damaged[72 + 2 + 10] ^= 1;
    fs::write(&path, &damaged)?;
    assert!(matches!(
        GpuPoint::open(root, Net::Main, NOW),
        GpuPoint::Blocked(_)
    ));
    assert_eq!(fs::read(path)?, damaged);
    assert!(!prior.join(migration::CURRENT).exists());
    Ok(())
}

#[test]
fn required_history_reissued_once_with_legacy_bank_preserved() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let dir = retained_profile(root, false, false)?;
    let old = old_history(root, RETIRED, RETIRED_HISTORY)?;
    let bytes = fs::read(dir.join("m51-b.pair"))?;
    let point = GpuPoint::open(root, Net::Main, NOW);
    assert!(point.pair().is_some());
    assert_eq!(fs::read(dir.join("m51-current"))?, old);
    let history = history::History::load(root, NOW);
    assert!(history.required());
    assert_eq!(
        history.pair().unwrap().export_history(),
        Some((RELEASE_RECEIPT, RELEASE_HISTORY))
    );
    let active = fs::read(dir.join("m51-current"))?;
    assert_ne!(active, old);
    assert_eq!(active[8], 0);
    assert_eq!(fs::read(dir.join("m51-b.pair"))?, bytes);
    drop(point);
    assert!(GpuPoint::open(root, Net::Main, NOW).pair().is_some());
    assert!(history::History::load(root, NOW).pair().is_some());
    assert_eq!(fs::read(dir.join("m51-current"))?, active);
    fs::remove_file(dir.join("m51-a.pair"))?;
    assert!(matches!(
        history::History::load(root, NOW),
        history::History::Damaged
    ));
    assert_eq!(fs::read(dir.join("m51-current"))?, active);
    Ok(())
}

#[test]
fn explicit_old_release_requires_owner_import_and_stays_private() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let prior = retained_profile(root, false, true)?;
    enroll(&root.join(REQUIRED).join(USER_M3))?;
    let mut point = GpuPoint::open(root, Net::Main, NOW);
    assert!(point.recovering() && point.anchor().is_none() && !point.public_basis(root));
    assert!(!prior.join(migration::CURRENT).exists());
    assert_eq!(history::recovery_height(root), Some(HEIGHT));
    assert!(matches!(
        history::History::load(root, NOW),
        history::History::Damaged
    ));
    let a = root.join("owned.gsz");
    let b = root.join("owned.gsk51");
    fs::write(&a, RELEASE_RECEIPT)?;
    fs::write(&b, RELEASE_HISTORY)?;
    let prepared = history::Prepared::import(
        root,
        &a,
        &b,
        history::hashes(RELEASE_RECEIPT, RELEASE_HISTORY),
        NOW,
    )?;
    assert!(prepared.permits_replacement() && prepared.repairs_boundary());
    prepared.commit(root)?;
    point.finish_recovery(root, NOW)?;
    assert_eq!(point.anchor().unwrap().point().tip().height, HEIGHT + 1);
    assert!(!point.public_basis(root));
    drop(point);
    let restarted = GpuPoint::open(root, Net::Main, NOW);
    assert_eq!(restarted.anchor().unwrap().point().tip().height, HEIGHT + 1);
    assert_eq!(fs::read(prior.join("point-a.gspoint"))?, RETIRED);
    assert!(!restarted.public_basis(root));
    Ok(())
}

#[test]
#[ignore = "requires GSZKR_046_KIT with old and new public 4149902 proofs"]
fn required_continuation_restarts_from_pinned_history_and_keeps_original() -> io::Result<()> {
    use sha2::Digest;
    let kit = std::path::PathBuf::from(
        std::env::var_os("GSZKR_046_KIT")
            .ok_or_else(|| io::Error::other("missing GSZKR_046_KIT"))?,
    );
    let old = kit.join("negative/4149902/GrinSight-Mainnet-4149902");
    let new = kit.join("points/4149902/GrinSight-Mainnet-4149902");
    let base = kit.join("points/4149868/GrinSight-Mainnet-4149868");
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let dir = retained_profile(root, false, true)?;
    let old_m3 = fs::read(old.with_extension("gsz"))?;
    let old_m51 = fs::read(old.with_extension("gsk51"))?;
    let pointer = old_history(root, &old_m3, &old_m51)?;
    assert!(GpuPoint::open(root, Net::Main, NOW).pair().is_some());
    let current = history::History::load(root, NOW);
    assert_eq!(current.pair().unwrap().header().height, HEIGHT);
    let backup = format!("m51-current.before-pins-{:x}", sha2::Sha256::digest(&pointer));
    assert_eq!(fs::read(dir.join(backup))?, pointer);
    let prepare = |files: &Path| {
        let a = files.with_extension("gsz");
        let b = files.with_extension("gsk51");
        history::Prepared::import(
            root,
            &a,
            &b,
            history::hashes(&fs::read(&a)?, &fs::read(&b)?),
            NOW,
        )
    };
    assert!(prepare(&old).is_err());
    assert!(prepare(&new).is_err());
    assert!(prepare(&base)?.permits_replacement());
    assert_eq!(
        history::History::load(root, NOW)
            .pair()
            .unwrap()
            .header()
            .height,
        HEIGHT
    );
    let point = GpuPoint::open(root, Net::Main, NOW);
    assert!(!point.public_basis(root));
    assert_eq!(point.anchor().unwrap().point().tip().height, HEIGHT + 1);
    Ok(())
}

#[test]
fn external_old_receipts_cannot_enroll_a_fresh_wallet() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join(INPUT);
    for raw in [FIRST, OLD_M3] {
        fs::write(&input, raw)?;
        assert!(matches!(GpuPoint::open(dir.path(), Net::Main, NOW), GpuPoint::Blocked(_)));
        assert!(!dir.path().join(STORE).exists());
        assert_eq!(fs::read(&input)?, raw);
    }
    Ok(())
}

#[test]
fn superseded_profile_keeps_both_banks_across_restarts() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join(STORE);
    Store::open(&root)?.install_at(FIRST, NOW)?;
    for _ in 0..2 {
        let opened = GpuPoint::open(dir.path(), Net::Main, NOW);
        assert_eq!(opened.pair().unwrap().export_bytes().0, RELEASE_RECEIPT);
        assert!(!opened.public_basis(dir.path()));
        for name in ["point-a.gspoint", "point-b.gspoint"] {
            assert_eq!(fs::read(root.join(name))?, FIRST);
        }
    }
    Ok(())
}

#[test]
fn foreign_receipts_are_never_a_basis_even_at_the_release_height() -> io::Result<()> {
    assert!(!migration::superseded(RELEASE_RECEIPT));
    assert!(!migration::superseded(RETIRED));
    for (height, nested) in [(HEIGHT + 1, false), (HEIGHT, true), (HEIGHT, false)] {
        let profile = tempfile::tempdir()?;
        let root = profile.path();
        let prior = retained_profile(root, nested, false)?;
        // A recognizable envelope with a different, untrusted proof.
        let mut foreign = RELEASE_RECEIPT.to_vec();
        foreign[172..180].copy_from_slice(&height.to_be_bytes());
        foreign[300] ^= 1;
        assert!(migration::superseded(&foreign));
        let spare = if nested { &b"broken"[..] } else { &foreign[..] };
        fs::write(prior.join("point-a.gspoint"), &foreign)?;
        fs::write(prior.join("point-b.gspoint"), spare)?;
        for _ in 0..2 {
            let point = GpuPoint::open(root, Net::Main, NOW);
            assert_eq!(point.pair().unwrap().export_bytes().0, RELEASE_RECEIPT);
            assert!(!point.public_basis(root));
            assert_eq!(fs::read(prior.join("point-a.gspoint"))?, foreign);
            assert_eq!(fs::read(prior.join("point-b.gspoint"))?, spare);
        }
    }
    Ok(())
}

#[test]
fn earlier_foreign_pair_needs_identical_banks_and_never_overrides_a_commit() -> io::Result<()> {
    for nested in [true, false] {
        let profile = tempfile::tempdir()?;
        let root = profile.path();
        let prior = retained_profile(root, nested, false)?;
        let open = || GpuPoint::open(root, Net::Main, NOW);
        let mut earlier = RELEASE_RECEIPT.to_vec();
        earlier[172..180].copy_from_slice(&(HEIGHT - 1).to_be_bytes());
        let a = prior.join("point-a.gspoint");
        let b = prior.join("point-b.gspoint");
        fs::write(&a, &earlier)?;
        fs::write(&b, b"broken")?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        let mut other = earlier.clone();
        other[300] ^= 1;
        fs::write(&b, &other)?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        fs::write(&b, &earlier)?;
        assert!(migration::pending(root)?.is_none());
        for _ in 0..2 {
            let point = open();
            assert_eq!(point.pair().unwrap().export_bytes().0, RELEASE_RECEIPT);
            assert!(!point.public_basis(root));
            assert_eq!(fs::read(&a)?, earlier);
            assert_eq!(fs::read(&b)?, earlier);
        }
        let committed = root.join(STORE).join("paired-4149868-pinned");
        fs::rename(&committed, root.join("missing-generation"))?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        assert!(!committed.exists());
    }
    Ok(())
}

#[test]
fn clean_profile_and_healthy_spare_survive_restart_but_two_unreadable_banks_stop() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let open = || GpuPoint::open(root, Net::Main, NOW);
    let store = root.join(STORE);
    let check = || {
        let point = open();
        assert_eq!(point.pair().unwrap().export_bytes().0, RELEASE_RECEIPT);
        assert!(point.public_basis(root));
    };
    check();
    check();
    let a = store.join("point-a.gspoint");
    let b = store.join("point-b.gspoint");
    let mut damaged = RELEASE_RECEIPT.to_vec();
    damaged[300] ^= 1;
    fs::write(&a, &damaged)?;
    check();
    fs::write(&a, b"broken-a")?;
    check();
    fs::write(&b, b"broken-b")?;
    for _ in 0..2 {
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        assert_eq!(fs::read(&a)?, b"broken-a");
        assert_eq!(fs::read(&b)?, b"broken-b");
    }
    Ok(())
}

#[test]
fn old_release_waits_for_an_authenticated_intersection() -> io::Result<()> {
    let m3 = OLD_M3;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join(STORE);
    Store::open(&root)?.install_at(m3, NOW)?;
    for _ in 0..2 {
        let point = GpuPoint::open(dir.path(), Net::Main, NOW);
        assert!(point.pair_required());
        assert!(point.pair().is_none());
        let old = point.anchor().unwrap();
        assert!(migrate(dir.path(), old, NOW, |_| true).is_err());
        assert!(!root.join(PAIRED).exists());
        assert_eq!(fs::read(root.join("point-a.gspoint"))?, m3);
        assert_eq!(fs::read(root.join("point-b.gspoint"))?, m3);
    }
    Ok(())
}

#[test]
fn a_mandatory_pair_never_falls_back_to_an_unpaired_bank() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join(STORE);
    let open = || GpuPoint::open(dir.path(), Net::Main, NOW);
    assert!(open().pair().is_some());
    let legacy = tempfile::tempdir()?;
    Store::open(legacy.path())?.install_at(FIRST, NOW)?;
    for name in ["point-a.gspoint", "anchor-a.log"] {
        fs::copy(legacy.path().join(name), root.join(name))?;
    }
    assert!(open().pair().is_some());
    fs::write(root.join("point-b.gspoint"), b"corrupt")?;
    assert!(matches!(open(), GpuPoint::Blocked(_)));
    assert!(dir.path().join(REQUIRED).join(PAIRED).is_dir());
    Ok(())
}

fn fixture(name: &str) -> io::Result<fs::File> {
    let path = std::env::var_os(name).ok_or_else(|| io::Error::other(format!("missing {name}")))?;
    fs::File::open(path)
}

// Accept u16-length-prefixed headers from the proof stand or a concatenated
// sequence of raw Mainnet headers. The production verifier checks every byte.
fn append_public_frames(
    journal: &mut fs::File,
    mut raw: &[u8],
    mut height: u64,
    last: u64,
    selected_cache: bool,
) -> io::Result<()> {
    while height <= last {
        if raw.len() < 249 {
            return Err(io::Error::other(format!("missing fixture header {height}")));
        }
        let framed = raw[..2] != [0, 5];
        let width = if framed {
            let w = u16::from_be_bytes(raw[..2].try_into().unwrap()) as usize;
            raw = &raw[2..];
            w
        } else {
            247 + (42 * usize::from(raw[246])).div_ceil(8)
        };
        if !(247..=fly_chain_headers::MAX_HEADER_LEN).contains(&width)
            || raw.len() < width
            || raw[2..10] != height.to_be_bytes()
        {
            return Err(io::Error::other(format!("bad fixture frame for {height}")));
        }
        let width_bytes = if selected_cache {
            (width as u16).to_le_bytes()
        } else {
            (width as u16).to_be_bytes()
        };
        journal.write_all(&width_bytes)?;
        journal.write_all(&raw[..width])?;
        raw = &raw[width..];
        height += 1;
    }
    journal.sync_all()
}

fn profile_with_prefix(dir: &Path) -> io::Result<()> {
    // Read only the final window of the historical prefix, not 4M blocks.
    let mut prefix = fixture("GRINSIGHT_M3_PREFIX")?;
    prefix.seek(SeekFrom::Start(
        prefix.metadata()?.len().saturating_sub(16 << 20),
    ))?;
    let mut window = Vec::new();
    prefix.take(16 << 20).read_to_end(&mut window)?;
    let first = 4_134_221_u64;
    let offset = window
        .windows(10)
        .position(|frame| frame[..2] == [0, 5] && frame[2..] == first.to_be_bytes())
        .and_then(|index| index.checked_sub(2))
        .ok_or_else(|| io::Error::other("prefix lacks first continuation"))?;
    let root = dir.join(STORE);
    Store::open(&root)?.install_at(FIRST, NOW)?;
    let mut journal = fs::OpenOptions::new()
        .append(true)
        .open(root.join("anchor-a.log"))?;
    append_public_frames(&mut journal, &window[offset..], first, 4_144_219, false)
}

#[test]
#[ignore = "requires GRINSIGHT_M3_PREFIX with historical public Mainnet headers"]
fn old_receipts_with_public_prefix() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    profile_with_prefix(dir.path())?;
    let old = Store::open(&dir.path().join(STORE))?.into_anchor(NOW)?;
    assert_eq!(old.base_point().tip().height, 4_134_220);
    assert_eq!(old.point().tip().height, 4_144_219);
    let fresh = tempfile::tempdir()?;
    let mut store = Store::open(fresh.path())?;
    let next = store.stage_pair(OLD_M3, Some(&old), NOW, |_| true)?;
    let pair = VerifiedPair::bind(next.base_point(), OLD_M5, NOW)?;
    assert_eq!(old.point().tip(), pair.header());
    assert_eq!(
        next.verified_header_at(4_144_219)?.as_ref(),
        Some(pair.header())
    );
    assert!(next.verified_header_at(4_144_218)?.is_none());
    Ok(())
}

pub(super) fn append_m3_tail(root: &Path) -> io::Result<std::path::PathBuf> {
    let mut tail = Vec::new();
    fixture("GRINSIGHT_M3_TAIL")?
        .take(16 << 20)
        .read_to_end(&mut tail)?;
    let path = root.join("anchor-a.log");
    let mut journal = fs::OpenOptions::new().append(true).open(&path)?;
    append_public_frames(&mut journal, &tail, 4_144_220, HEIGHT + 1, false)?;
    Ok(path)
}

#[test]
#[ignore = "requires GRINSIGHT_M3_TAIL covering 4144220..4149869"]
fn public_headers_upgrade_replay_and_restart() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join(STORE);
    Store::open(&root)?.install_at(OLD_M3, NOW)?;
    let path = append_m3_tail(&root)?;
    let original = fs::read(&path)?;
    let mut seen = 0;
    let interrupted = GpuPoint::load(dir.path(), Net::Main, NOW, &mut true, |height| {
        if height == HEIGHT + 1 {
            seen += 1;
        }
        seen < 2
    });
    assert!(matches!(interrupted, Err(err) if err.kind() == io::ErrorKind::ConnectionAborted));
    assert_eq!(fs::read(&path)?, original);
    assert!(!root.join(PAIRED).exists());
    let mut tip = None;
    for index in 0..2 {
        let point = GpuPoint::open(dir.path(), Net::Main, NOW);
        let anchor = point
            .anchor()
            .ok_or_else(|| io::Error::other("upgrade did not reopen"))?;
        let pair = point.pair().unwrap();
        assert_eq!(pair.header().height, HEIGHT);
        assert_eq!(
            anchor.verified_header_at(HEIGHT)?.as_ref(),
            Some(pair.header())
        );
        assert_eq!(anchor.point().tip().height, HEIGHT + 1);
        assert_eq!(
            anchor.verified_header_at(HEIGHT + 1)?.as_ref(),
            Some(anchor.point().tip())
        );
        assert_eq!(
            tip.get_or_insert_with(|| anchor.point().tip().clone()),
            anchor.point().tip()
        );
        if index == 0 {
            // A changed timestamp leaves the Grin PoW hash unchanged. The
            // journal lookup must authenticate the full frame nonetheless.
            let journal = root.join(PAIRED).join("anchor-a.log");
            let mut bytes = fs::read(&journal)?;
            let field = 8 + 64 + 2 + 2 + 8;
            bytes[field] ^= 1;
            fs::write(&journal, &bytes)?;
            assert!(anchor.verified_header_at(HEIGHT + 1).is_err());
            bytes[field] ^= 1;
            fs::write(&journal, &bytes)?;
        }
        drop(point);
        fs::write(root.join(PAIRED).join("point-a.gspoint"), b"damaged")?;
    }
    fs::write(root.join(PAIRED).join("point-b.gspoint"), b"damaged")?;
    assert!(matches!(
        GpuPoint::open(dir.path(), Net::Main, NOW),
        GpuPoint::Blocked(_)
    ));
    assert_eq!(fs::read(&path)?, original);
    Ok(())
}

#[test]
#[ignore = "requires GRINSIGHT_M3_TAIL covering 4144220..4149869"]
fn public_headers_upgrade_during_sync_reuses_only_the_verified_selection() -> io::Result<()> {
    use super::super::gpu_archive;
    use fly_chain_headers::chain::FILE_NAME;

    let dir = tempfile::tempdir()?;
    let root = dir.path().join(STORE);
    Store::open(&root)?.install_at(OLD_M3, NOW)?;
    let mut gpu = GpuPoint::open(dir.path(), Net::Main, NOW);
    assert!(gpu.pair_required() && gpu.pair().is_none());
    let old = gpu.anchor().unwrap();
    let record = old.verified_start_record().unwrap();
    let hash: String = old
        .base_point()
        .endpoint()
        .header_hash()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let selected = root.join(format!("selected-{hash}"));
    let open_chain = || {
        HeaderChain::open(&selected, Net::Main, &record)
            .map_err(|e| io::Error::other(format!("open: {e:?}")))
    };
    drop(open_chain()?);
    let mut tail = Vec::new();
    fixture("GRINSIGHT_M3_TAIL")?
        .take(16 << 20)
        .read_to_end(&mut tail)?;
    let file = selected.join(FILE_NAME);
    let mut headers = fs::OpenOptions::new().append(true).open(&file)?;
    append_public_frames(&mut headers, &tail, 4_144_220, HEIGHT + 1, true)?;
    drop(headers);
    let (chain, opened) = open_chain()?;
    assert_eq!(opened.cut_bytes, 0);
    assert_eq!(chain.tip().height, HEIGHT + 1);
    for _ in 0..100 {
        gpu.advance(&chain, NOW);
        if gpu.ready_for(&chain) {
            break;
        }
    }
    assert!(gpu.ready_for(&chain), "{}", gpu.report(&chain));
    assert_eq!(gpu.pair().unwrap().header().height, HEIGHT);
    drop(chain);
    drop(gpu);

    let point = GpuPoint::open(dir.path(), Net::Main, NOW);
    let select = || {
        let mut settings = super::tests::offline_settings(dir.path());
        settings.record = fly_chain_headers::baked_point(Net::Main)
            .unwrap()
            .record
            .to_vec();
        gpu_archive::startup(&mut settings, &point)
    };
    assert_eq!(select()?, selected);
    // Matching folder name alone must never select a foreign or damaged file.
    let mut damaged = fs::read(&file)?;
    damaged[24] ^= 1;
    fs::write(&file, &damaged)?;
    assert_ne!(select()?, selected);
    assert_eq!(fs::read(&file)?, damaged);
    Ok(())
}

#[test]
fn rejected_recovery_input_cannot_hide_a_working_pair() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let open = || GpuPoint::open(path, Net::Main, NOW);
    assert!(open().pair().is_some());
    let input = path.join(INPUT);
    fs::write(&input, FIRST)?;
    assert!(open().pair().is_some());
    fs::File::create(&input)?.set_len(64 << 20)?;
    assert!(open().pair().is_some());
    for bank in ["point-a.gspoint", "point-b.gspoint"] {
        let slot = path.join(STORE).join(bank);
        assert_eq!(fs::read(&slot)?, RELEASE_RECEIPT);
        fs::write(slot, b"broken")?;
    }
    assert!(matches!(open(), GpuPoint::Blocked(_)));
    fs::write(input, RELEASE_RECEIPT)?;
    assert!(open().pair().is_some());
    Ok(())
}
