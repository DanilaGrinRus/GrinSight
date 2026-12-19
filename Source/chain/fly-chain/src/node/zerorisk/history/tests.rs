use super::*;
use crate::node::{
    self,
    zerorisk::{
        tests::offline_settings, HEIGHT, INPUT, RELEASE_HISTORY, RELEASE_KERNELS, RELEASE_RECEIPT,
    },
};
use fly_chain_headers::Net;
use serde_json::{json, Value};
use std::{
    fs,
    sync::{atomic::AtomicBool, mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

const NOW: u64 = 2_000_000_000;

#[test]
fn m51_staged_cancel_failure_restart_repair_and_no_downgrade() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let store = root.join(STORE);
    fs::create_dir(&store)?;
    fs::create_dir(root.join(REQUIRED))?;
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
    let prepare = || Prepared::stage(&store, pair.clone());
    drop(prepare()?);
    assert!(!History::load(root, NOW).required());
    let late = prepare()?;
    prepare()?.commit(root)?;
    assert!(late.commit(root).is_err());
    let old = selection(&store)?;
    let mut damaged = prepare()?;
    damaged.bank.write_all(b"changed")?;
    assert!(damaged.commit(root).is_err());
    fs::create_dir(store.join(BANKS[1]))?;
    assert!(prepare()?.commit(root).is_err());
    fs::remove_dir(store.join(BANKS[1]))?;
    assert_eq!(selection(&store)?, old);
    let restored = History::load(root, NOW);
    assert_eq!(
        restored.pair().unwrap().export_history(),
        pair.export_history()
    );
    let external = root.join(REQUIRED).join(POLICY);
    fs::remove_dir(&external)?;
    assert!(History::load(root, NOW).pair().is_some());
    assert!(external.is_dir());
    fs::remove_dir(&external)?;
    fs::remove_dir(store.join(POLICY))?;
    fs::remove_file(store.join(SELECTED))?;
    assert!(matches!(History::load(root, NOW), History::Damaged));
    prepare()?.commit(root)?;
    let path = store.join(BANKS[0]);
    let mut legacy = (RELEASE_RECEIPT.len() as u32).to_be_bytes().to_vec();
    legacy.extend(RELEASE_RECEIPT);
    legacy.extend(RELEASE_KERNELS);
    fs::write(&path, legacy)?;
    assert!(matches!(History::load(root, NOW), History::Damaged));
    fs::remove_file(&path)?;
    assert!(matches!(History::load(root, NOW), History::Damaged));
    fs::remove_file(store.join(SELECTED))?;
    assert!(matches!(History::load(root, NOW), History::Damaged));
    prepare()?.commit(root)?;
    assert_eq!(
        History::load(root, NOW).pair().unwrap().export_history(),
        pair.export_history()
    );
    Ok(())
}

#[test]
fn m51_legacy_user_profile_stays_legacy_and_uses_two_exact_files() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join(INPUT), RELEASE_RECEIPT)?;
    assert!(super::super::GpuPoint::open(root, Net::Main, NOW)
        .pair()
        .is_some());
    assert!(!History::load(root, NOW).required());
    let a = root.join("exact.gsz");
    let b = root.join("exact.gsk51");
    fs::write(&a, RELEASE_RECEIPT)?;
    fs::write(&b, RELEASE_HISTORY)?;
    let expected = hashes(RELEASE_RECEIPT, RELEASE_HISTORY);
    assert_eq!(
        expected[0],
        "eeb49ce9391bb0ae22d584a7e01dfcf42a690489ac99d07fb6c823c1c1c603ef"
    );
    assert_eq!(
        expected[1],
        "7f7811a077709c8aa31d48b52ef314f6b1c37d81d3581b717e4b2b294e89f9b5"
    );
    Prepared::import(root, &a, &b, expected.clone(), NOW)?.commit(root)?;
    fs::write(&b, RELEASE_KERNELS)?;
    assert!(Prepared::import(root, &a, &b, expected.clone(), NOW).is_err());
    fs::remove_file(&b)?;
    assert!(Prepared::import(root, &a, &b, expected.clone(), NOW).is_err());
    let snapshot = History::load(root, NOW);
    let (a, b) = snapshot.pair().unwrap().export_history().unwrap();
    assert_eq!(hashes(a, b), expected);
    Ok(())
}

fn inspect(root: &Path, record: &[u8], examine: impl FnMut(&mut node::Node)) {
    inspect_mode(root, record, &node::StartMode::default(), examine);
}

fn inspect_mode(
    root: &Path,
    record: &[u8],
    mode: &node::StartMode,
    mut examine: impl FnMut(&mut node::Node),
) {
    let mut settings = offline_settings(root);
    settings.record = record.to_owned();
    let (events, inbox) = mpsc::sync_channel(4);
    let view = Arc::new(Mutex::new(node::View::default()));
    let mut ran = false;
    node::run_generation(
        settings,
        view.clone(),
        Arc::new(AtomicBool::new(false)),
        events,
        &inbox,
        Vec::new(),
        mode,
        Some(&mut |node| {
            ran = true;
            examine(node);
        }),
    );
    assert!(
        ran,
        "node startup failed: {:?}",
        view.lock().unwrap().failed
    );
}

#[test]
fn short_archive_can_restart_earlier_without_publishing_or_losing_the_receipt() {
    Net::Main.enter();
    let dir = tempfile::tempdir().unwrap();
    let record = fly_chain_headers::baked_point(Net::Main).unwrap().record;
    let ordinary = fly_chain_headers::checkpoint::check(record, Net::Main).unwrap().height();
    let root = dir.path();
    let early = node::archive_height(4_154_399);
    let mature = node::archive_height(4_154_400);
    assert!(node::maturity_floor(early) < HEIGHT);
    assert!(node::maturity_floor(mature) >= HEIGHT);
    inspect(root, record, |n| {
        assert_eq!(n.chain.start().height(), HEIGHT);
        assert!(n.wait_for_maturity_context(early));
        assert_eq!(n.archive_wait.as_ref().unwrap().release, Some(ordinary));
        assert!(!n.wait_for_maturity_context(mature));
        assert!(n.archive_wait.is_none());
        assert!(n.current_view().wallet_status().selected.is_none());
    });
    let retry = node::StartMode { automatic: false, ordinary: true };
    for mode in [retry, node::StartMode::default()] {
        inspect_mode(root, record, &mode, |n| {
            assert_eq!(n.chain.start().height(), ordinary);
            assert!(n.gpu_point.release_basis(root));
            assert!(!n.gpu_point.ready_for(&n.chain));
            assert!(!n.gpu_basis_ready());
            assert!(!n.wait_for_maturity_context(early));
            assert!(n.current_view().wallet_status().selected.is_none());
        });
    }
}

#[test]
fn m51_offline_node_clean_restart_no_archive_and_stale_worker() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    Net::Main.enter();
    let record = gpu_point::resume::VerifiedPoint::open(RELEASE_RECEIPT)
        .unwrap()
        .checkpoint_record()
        .unwrap();
    let sources = tempfile::tempdir()?;
    let a = sources.path().join("sample.gsz");
    let b = sources.path().join("sample.gsk51");
    fs::write(&a, RELEASE_RECEIPT)?;
    fs::write(&b, RELEASE_HISTORY)?;
    let [m3, m51] = hashes(RELEASE_RECEIPT, RELEASE_HISTORY);
    let request = json!({"action":"import_zerorisk","expected_kind":"gspair51",
        "file_path":a,"kernel_path":b,"m3_sha256":m3,"m51_sha256":m51});
    let status = |n: &mut node::Node| -> Value {
        let answer = n.checkpoint_control(&json!({"action":"status"})).unwrap();
        let reply: Value = serde_json::from_str(&answer).unwrap();
        assert!(reply["verified_cursor"].is_null());
        assert!(!n.gpu_basis_ready());
        assert!(n.current_view().wallet_status().selected.is_none());
        reply["gpu_point"].clone()
    };
    let import = |n: &mut node::Node, cancel: bool| {
        let (reply, answer) = mpsc::sync_channel(1);
        n.start_history_import(&request, &reply).unwrap();
        if cancel {
            // Switch to a verified older journal while proof checking runs,
            // then return to the original branch (ABA). A tip-only comparison
            // at publish time would accept this obsolete worker.
            let old =
                gpu_point::resume::VerifiedPoint::open(crate::node::zerorisk::OLD_M3).unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let (mut shorter, _) = fly_chain_headers::chain::HeaderChain::open(
                tmp.path(),
                Net::Main,
                &old.checkpoint_record().unwrap(),
            )
            .unwrap();
            n.update_headers(|n| std::mem::swap(&mut n.chain, &mut shorter));
            assert!(status(n)["kernel_history_height"].is_null());
            assert!(!n.gpu_basis_ready());
            n.update_headers(|n| std::mem::swap(&mut n.chain, &mut shorter));
        }
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            n.maintain_points();
            if let Ok(result) = answer.try_recv() {
                return result;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    for pass in 0..2 {
        let start = Instant::now();
        inspect(root, &record, |n| {
            let gpu = status(n);
            let required = cfg!(feature = "m51-acceptance");
            println!(
                "offline chain pass={pass} feature={required} ms={} H={} M5.1={} ready=false",
                start.elapsed().as_millis(),
                gpu["pair_height"],
                gpu["kernel_history_height"]
            );
            assert_eq!(gpu["pair_height"], HEIGHT);
            assert_eq!(gpu["kernel_history_required"], required);
            assert_eq!(gpu["kernel_history_height"], HEIGHT);
            assert_eq!(gpu["m5"]["kernels"], 6_487_074);
            if pass == 1 {
                let active = n.active_boundary().unwrap();
                let mut other = active.header().clone();
                other.kernel_mmr_size += 1;
                assert_eq!(other.height, active.header().height);
                assert!(!node::gszkr::history::same_boundary(active, &other));
                let saved = selection(&root.join(STORE)).unwrap();
                assert!(import(n, true).is_err());
                assert_eq!(selection(&root.join(STORE)).unwrap(), saved);
                let ok: Value = serde_json::from_str(&import(n, false).unwrap()).unwrap();
                assert_eq!(ok["m51_sha256"], m51);
                assert_eq!(status(n)["kernel_history_height"], HEIGHT);
            }
        });
    }
    let marker = selection(&root.join(STORE))?.unwrap();
    fs::remove_file(root.join(STORE).join(BANKS[marker[8] as usize]))?;
    inspect(root, &record, |n| {
        let gpu = status(n);
        assert_eq!(gpu["kernel_history_error"], "history_required");
        assert!(gpu["kernel_history_height"].is_null());
        assert!(n.active_boundary().is_none());
        assert!(import(n, false).is_ok());
    });
    inspect(root, &record, |n| {
        assert_eq!(status(n)["kernel_history_height"], HEIGHT);
    });
    // A retired one-shot import must still reach the node's import worker.
    // The wallet and publisher remain gated throughout this offline recovery.
    let personal = tempfile::tempdir()?;
    let root = personal.path();
    super::super::migration_tests::retained_profile(root, false, false)?;
    enroll(&root.join(REQUIRED).join(super::super::USER_M3))?;
    inspect(root, &record, |n| {
        assert!(n.gpu_point.recovering());
        assert!(n.active_boundary().is_none());
        assert_eq!(status(n)["kernel_history_needed"], HEIGHT);
        assert!(import(n, false).is_ok());
        assert!(!n.gpu_point.recovering());
        assert_eq!(status(n)["kernel_history_height"], HEIGHT);
        assert!(!n.gpu_point.public_basis(root));
    });
    inspect(root, &record, |n| {
        assert_eq!(status(n)["kernel_history_height"], HEIGHT);
        assert!(!n.gpu_point.public_basis(root));
    });
    Ok(())
}

#[test]
fn full_import_binds_private_origin_header_and_m6_to_the_selected_generation() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let point = super::super::GpuPoint::open(root, Net::Main, NOW);
    let pair = point.pair().unwrap().clone();
    let m6 = include_bytes!("../../GrinSight-Mainnet-4149868.gsrpoint");
    let store = root.join(STORE);
    let before = selection(&store)?;
    assert!(point.public_basis(root));
    assert!(Prepared::import_full(root, pair.clone(), &m6[..m6.len() - 1]).is_err());
    drop(Prepared::import_full(root, pair.clone(), m6)?);
    assert_eq!(selection(&store)?, before);
    assert!(point.public_basis(root));
    let checked = Prepared::import_full(root, pair.clone(), m6)?.commit(root)?;
    assert!(!point.public_basis(root));
    assert_eq!(
        manual_range(root, &checked)?.as_ref().map(|point| point.raw()),
        Some(m6.as_slice())
    );
    drop(point);
    let point = super::super::GpuPoint::open(root, Net::Main, NOW);
    let restored = History::load(root, NOW);
    assert_eq!(
        restored.pair().unwrap().export_history(),
        pair.export_history()
    );
    assert_eq!(
        manual_range(root, restored.pair().unwrap())?.as_ref().map(|point| point.raw()),
        Some(m6.as_slice())
    );
    assert!(!point.public_basis(root));
    let marker = selection(&store)?.unwrap();
    let name = selected_bank(&marker).unwrap().0;
    let mut bank = fs::read(store.join(name))?;
    // Changing the metadata and updating the slot digest cannot make a
    // different full header agree with the locally verified receipt.
    bank[12] ^= 1;
    let mut forged = marker;
    forged[9..].copy_from_slice(&Sha256::digest(&bank));
    fs::write(store.join(name), &bank)?;
    fs::write(store.join(SELECTED), forged)?;
    assert!(matches!(History::load(root, NOW), History::Damaged));
    assert!(manual_range(root, &checked).is_err());
    assert!(!point.public_basis(root));
    Ok(())
}
