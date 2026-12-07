//! A local recursive receipt authenticates headers. The node continues to use its
//! ordinary peers, archive, block bodies and public tip selection.
use fly_chain_headers::{chain::HeaderChain, Net};
use serde_json::{json, Value};
use std::{fs, io, path::Path};

pub(super) const INPUT: &str = "zerorisk.gspoint";
const STORE: &str = "gpu-point";
// Kept outside the two generations so losing the store cannot silently
// downgrade an enrolled profile to the ordinary bootstrap.
const REQUIRED: &str = "zerorisk-required-v1";
#[cfg(not(target_os = "emscripten"))]
const RELEASE_RECEIPT: &[u8] = include_bytes!("GrinSight-Mainnet-4134220.gsz");

pub(super) enum GpuPoint {
    Absent,
    Blocked(String),
    #[cfg(not(target_os = "emscripten"))]
    Active {
        anchor: Box<gpu_point::anchor::Anchor<'static>>,
        phase: &'static str,
        error: Option<io::Error>,
    },
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Publish both verified generations together. An interrupted first start leaves
/// either no visible store or a complete one. Existing generations are reopened
/// by the ordinary path, even if one is damaged or a newer anchor has been saved.
#[cfg(not(target_os = "emscripten"))]
fn install_release_store(dir: &Path, storage: &Path, now: u64) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let stage = tempfile::Builder::new().prefix(".zerorisk-install-").tempdir_in(dir)?;
    gpu_point::store::Store::open(stage.path())?.install_at(RELEASE_RECEIPT, now)?;
    fly_chain_headers::chain::sync_directory(stage.path())?;
    match fs::rename(stage.path(), storage) {
        Ok(()) => fly_chain_headers::chain::sync_directory(dir),
        // Another process can finish the same first launch while we verify.
        Err(_) if exists(storage)? => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(target_os = "emscripten"))]
fn error_kind(why: &io::Error) -> Option<&'static str> {
    (matches!(why.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        | io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::WriteZero)
        || cfg!(windows) && matches!(why.raw_os_error(), Some(32 | 33))).then_some("storage")
}

pub(super) enum Startup<'a> {
    Replay(u64),
    Wait(&'a io::Error),
}

impl GpuPoint {
    pub(super) fn configured(&self) -> bool {
        !matches!(self, Self::Absent)
    }

    /// A verified anchor gates the wallet tip; the sampled proof adds nothing.
    pub(super) fn gates_tip(&self) -> bool {
        #[cfg(not(target_os = "emscripten"))]
        if matches!(self, Self::Active { .. }) {
            return true;
        }
        false
    }

    #[cfg(not(target_os = "emscripten"))]
    pub(super) fn anchor(&self) -> Option<&gpu_point::anchor::Anchor<'static>> {
        match self {
            Self::Active { anchor, .. } => Some(anchor),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn open(dir: &Path, net: Net, now: u64) -> Self {
        Self::load(dir, net, now, &mut true, |_| true).unwrap_or_else(|error| Self::Blocked(error.to_string()))
    }

    pub(super) fn open_for_start(
        dir: &Path, net: Net, mut clock: impl FnMut() -> u64,
        mut progress: impl FnMut(Startup<'_>) -> bool,
    ) -> Option<Self> {
        let mut waiting = false;
        let mut allow_release = true;
        loop {
            let mut stopped = false;
            let loaded = Self::load(dir, net, clock(), &mut allow_release, |height| {
                stopped = !progress(Startup::Replay(height));
                !stopped
            });
            if stopped { return None; }
            match loaded {
                Ok(Self::Absent) if waiting => return Some(Self::Blocked(
                    "the required ZeroRisk point disappeared while waiting".into())),
                Ok(point) => return Some(point),
                Err(error) if matches!(error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
                    || cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) => {
                    waiting = true;
                    if !progress(Startup::Wait(&error)) { return None; }
                }
                Err(error) => return Some(Self::Blocked(error.to_string())),
            }
        }
    }

    fn load(dir: &Path, net: Net, now: u64, allow_release: &mut bool, progress: impl FnMut(u64) -> bool) -> io::Result<Self> {
        let input = dir.join(INPUT);
        let storage = dir.join(STORE);
        let supplied = exists(&input)?;
        let required = dir.join(REQUIRED);
        let enrolled = exists(&required)?;
        if !supplied && !exists(&storage)? {
            if enrolled {
                return Err(io::Error::new(io::ErrorKind::NotFound,
                    "the verified ZeroRisk store is missing; restore the point file"));
            }
            #[cfg(not(target_os = "emscripten"))]
            if net == Net::Main && *allow_release {
                install_release_store(dir, &storage, now)?;
            } else {
                return Ok(Self::Absent);
            }
            #[cfg(target_os = "emscripten")]
            return Ok(Self::Absent);
        }
        *allow_release = false;
        if net != Net::Main {
            return Err(io::Error::other("ZeroRisk points require Grin Mainnet"));
        }
        #[cfg(not(target_os = "emscripten"))]
        {
            let store = gpu_point::store::Store::open(&storage)?;
            let anchor = Box::new(store.resume_observed(supplied.then_some(input.as_path()), now, progress)?);
            if !enrolled {
                fs::create_dir(&required)?;
                fly_chain_headers::chain::sync_directory(dir)?;
            }
            Ok(Self::Active {
                anchor,
                phase: "checking",
                error: None,
            })
        }
        #[cfg(target_os = "emscripten")]
        {
            let _ = (now, progress);
            Err(io::Error::other(
                "ZeroRisk verification is unavailable on this target",
            ))
        }
    }

    pub(super) fn advance(&mut self, selected: &HeaderChain, now: u64) {
        #[cfg(not(target_os = "emscripten"))]
        if let Self::Active {
            anchor,
            phase,
            error,
        } = self
        {
            use gpu_point::anchor::Progress;
            match anchor.maintain_selected(selected, now) {
                Ok(progress) => {
                    *phase = match progress {
                        Progress::Current => "current",
                        Progress::Advanced(_) if anchor.point().tip() == selected.tip_header() => {
                            "current"
                        }
                        Progress::Advanced(_) => "advancing",
                        Progress::Rebasing => "rebasing",
                        Progress::WaitingForHeaders => "catching_up",
                        Progress::NeedsRebase => "awaiting_overlap",
                    };
                    *error = None;
                }
                Err(why) => {
                    *phase = "error";
                    *error = Some(why);
                }
            }
        }
        #[cfg(target_os = "emscripten")]
        let _ = (selected, now);
    }

    pub(super) fn ready_for(&self, selected: &HeaderChain) -> bool {
        match self {
            Self::Absent => true,
            Self::Blocked(_) => false,
            #[cfg(not(target_os = "emscripten"))]
            Self::Active { anchor, phase, .. } => {
                *phase == "current"
                    && !selected.switch_pending()
                    && anchor.point().tip() == selected.tip_header()
            }
        }
    }

    pub(super) fn report(&self, selected: &HeaderChain) -> Value {
        match self {
            Self::Absent => json!({"state":"absent"}),
            Self::Blocked(error) => json!({"state":"error","error":error}),
            #[cfg(not(target_os = "emscripten"))]
            Self::Active {
                anchor,
                phase,
                error,
            } => json!({
                "state": if *phase == "current" && !self.ready_for(selected) { "checking" } else { phase },
                "proof_height": anchor.point().endpoint().height(),
                "anchor_height": anchor.point().tip().height,
                "selected_start_height": selected.start().height(),
                "selected_height": selected.tip().height,
                "error": error.as_ref().map(ToString::to_string),
                "error_kind": error.as_ref().and_then(error_kind),
            }),
        }
    }

    pub(super) fn pending_reason(&self, selected: &HeaderChain) -> Option<String> {
        if self.ready_for(selected) {
            return None;
        }
        match self {
            Self::Absent => None,
            Self::Blocked(why) => Some(format!("ZeroRisk point rejected: {why}")),
            #[cfg(not(target_os = "emscripten"))]
            Self::Active { anchor, phase: "catching_up", .. } => Some(format!(
                "Waiting for verified headers to catch up with the saved ZeroRisk anchor (selected block {}, anchor block {}).",
                selected.tip().height, anchor.point().tip().height
            )),
            #[cfg(not(target_os = "emscripten"))]
            Self::Active {
                anchor,
                phase,
                ..
            } if *phase == "awaiting_overlap" => Some(format!(
                "ZeroRisk anchor at block {} needs common verified headers with the selected chain (blocks {} to {}). Load a verified point on this chain with overlapping headers.",
                anchor.point().tip().height, selected.start().height(), selected.tip().height
            )),
            #[cfg(not(target_os = "emscripten"))]
            Self::Active { anchor, phase, error } => Some(format!(
                "ZeroRisk anchor at block {}, selected tip {}: {}",
                anchor.point().tip().height,
                selected.tip().height,
                error.as_ref().map(ToString::to_string).unwrap_or_else(|| (*phase).to_owned())
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{error::Error, fs};

    #[test]
    #[cfg(not(target_os = "emscripten"))]
    #[ignore = "uses the offline early GPU_POINT_FIXTURE receipt"]
    fn clock_correction_reopens_the_same_profile_in_one_start() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        fs::copy(std::env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?, dir.path().join(INPUT))?;
        for enrolled in [false, true] {
            if enrolled {
                fs::remove_file(dir.path().join(INPUT))?;
            }
            let mut first = true;
            let mut waits = 0;
            let point = GpuPoint::open_for_start(dir.path(), Net::Main, || {
                if std::mem::take(&mut first) { 0 } else { 2_000_000_000 }
            }, |progress| {
                let Startup::Wait(error) = progress else { return true; };
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert_eq!(dir.path().join(REQUIRED).exists(), enrolled);
                waits += 1;
                true
            }).ok_or("startup cancelled")?;
            assert_eq!(waits, 1);
            assert_eq!(point.anchor().ok_or("missing anchor")?.point().tip().height, 40);
            assert!(dir.path().join(REQUIRED).exists());
        }
        Ok(())
    }

    #[cfg(not(target_os = "emscripten"))]
    #[test]
    #[ignore = "uses GPU_POINT_FIXTURE and the offline public header journal"]
    fn replay_serves_status_and_stops_without_losing_the_suffix() -> Result<(), Box<dyn Error>> {
        use crate::node::{self, Event};
        use std::{fs::OpenOptions, sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex}, time::{Duration, Instant}};
        let dir = tempfile::tempdir()?;
        fs::copy(std::env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?, dir.path().join(INPUT))?;
        assert!(GpuPoint::open(dir.path(), Net::Main, 2_000_000_000).anchor().is_some());
        let tail = std::env::var_os("GPU_POINT_PUBLIC_TAIL").ok_or("GPU_POINT_PUBLIC_TAIL")?;
        let journal = dir.path().join(STORE).join("anchor-a.log");
        let mut log = OpenOptions::new().append(true).open(&journal)?;
        io::copy(&mut fs::File::open(tail)?, &mut log)?;
        log.sync_all()?;
        drop(log);
        let before = fs::read(&journal)?;
        let settings = offline_settings(dir.path());
        let view = Arc::new(Mutex::new(node::View::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (send, recv) = mpsc::sync_channel(4);
        let ask = || -> Result<_, Box<dyn Error>> {
            let (reply, answer) = mpsc::sync_channel(1);
            send.send(Event::CheckpointControl { request: r#"{"action":"status"}"#.into(), reply })
                .map_err(|_| "status channel closed")?;
            Ok(answer)
        };
        let answer = ask()?;
        let started = Instant::now();
        let worker_stop = stop.clone();
        let events = send.clone();
        let worker = std::thread::spawn(move || node::run(settings, view, worker_stop, events, recv));
        let read_height = |answer: mpsc::Receiver<Result<String, String>>| -> Result<u64, Box<dyn Error>> {
            let status: Value = serde_json::from_str(&answer.recv_timeout(Duration::from_secs(10))??)?;
            assert_eq!(status.pointer("/gpu_point/state").and_then(Value::as_str), Some("replaying"));
            status.pointer("/gpu_point/height").and_then(Value::as_u64).ok_or("missing replay height".into())
        };
        let first = read_height(answer)?;
        let next = read_height(ask()?)?;
        assert!(next > first);
        let cancel = Instant::now();
        stop.store(true, Ordering::Relaxed);
        worker.join().map_err(|_| "startup thread panicked")?;
        eprintln!("replay progress {first} -> {next} in {:?}; shutdown {:?}", cancel.duration_since(started), cancel.elapsed());
        assert!(cancel.elapsed() < Duration::from_secs(5));
        assert_eq!(before, fs::read(&journal)?);
        let reopen = Instant::now();
        let anchor = GpuPoint::open(dir.path(), Net::Main, 2_000_000_000);
        assert_eq!(anchor.anchor().ok_or("no recovered anchor")?.point().tip().height, 20_481);
        eprintln!("reopened at 20481 in {:?}", reopen.elapsed());
        Ok(())
    }

    #[cfg(not(target_os = "emscripten"))]
    #[test]
    #[ignore = "uses the offline GPU_POINT_NEWER receipt"]
    fn retired_file_choice_uses_the_same_gpu_startup_checks_as_release() -> Result<(), Box<dyn Error>> {
        use crate::PointKind;
        let dir = tempfile::tempdir()?;
        fs::copy(std::env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?, dir.path().join(INPUT))?;
        let gpu = GpuPoint::open(dir.path(), Net::Main, 2_000_000_000);
        assert!(gpu.anchor().is_some());
        let select = |kind, record: Vec<u8>| -> io::Result<_> {
            let mut settings = offline_settings(dir.path());
            settings.record = record;
            settings.point = kind;
            let path = super::super::gpu_archive::startup(&mut settings, &gpu)?;
            Ok((path, settings.point))
        };
        // Both release origins enter GPU eligibility and validate the ordinary record,
        // even with an early receipt that cannot seed a modern archive.
        for kind in [PointKind::Release, PointKind::ReleaseAfterRetirement] {
            let refusal = select(kind, vec![]).err().ok_or("accepted an empty release record")?;
            assert_eq!(refusal.to_string(), "invalid release header record");
            let baked = fly_chain_headers::baked_point(Net::Main).ok_or("missing release point")?;
            let (path, _) = select(kind, baked.record.to_owned())?;
            assert_eq!(path, dir.path());
        }
        assert_eq!(select(PointKind::Genesis, vec![])?, (dir.path().to_owned(), PointKind::Genesis));
        Ok(())
    }

    #[test]
    fn testnet_without_a_point_leaves_the_old_start_untouched() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let point = GpuPoint::open(directory.path(), Net::Test, 2_000_000_000);
        assert!(!point.configured());
        assert_eq!(fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }

    /// 0.5.2B: the built-in point is accepted only as it is: a changed byte
    /// in the result, in the proof or in the context is refused, whoever
    /// made the file. This is the check itself, not a comparison of files.
    #[cfg(not(target_os = "emscripten"))]
    #[test]
    fn a_changed_byte_anywhere_in_the_built_in_point_is_refused() -> Result<(), Box<dyn Error>> {
        use gpu_point::resume::{PointError, VerifiedPoint};
        Net::Main.enter();
        let point = VerifiedPoint::open(RELEASE_RECEIPT).map_err(|e| e.to_string())?;
        assert_eq!(point.tip().height, 4_134_220);
        let length = usize::try_from(u32::from_be_bytes(RELEASE_RECEIPT.get(8..12).ok_or("short")?.try_into()?))?;
        // the point: tag (8), length (4), the receipt (tag 8, journal, proof), the context
        let journal_hash = 12 + 8 + 8 + 32 + 112 + 8 + 4;
        let proof_middle = 12 + length / 2;
        let context = 12 + length + 40;
        for (at, what) in [(journal_hash, "result"), (proof_middle, "proof"), (context, "context")] {
            let mut changed = RELEASE_RECEIPT.to_vec();
            *changed.get_mut(at).ok_or("offset")? ^= 1;
            let opened = VerifiedPoint::open(&changed);
            match what {
                "context" => assert!(opened.is_err(), "a changed {what} was accepted"),
                _ => assert!(matches!(opened, Err(PointError::Proof(_))), "a changed {what} was not refused by the proof"),
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "emscripten"))]
    #[test]
    fn release_receipt_bootstraps_both_generations_only_once() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let profile = directory.path().join("chain");
        let now = 2_000_000_000;
        let open = || GpuPoint::open(&profile, Net::Main, now);
        let height = |point: GpuPoint| point.anchor().map(|anchor| anchor.point().tip().height);
        assert_eq!(height(open()), Some(4_134_220));
        assert!(profile.join(REQUIRED).is_dir());
        assert!(!profile.join(INPUT).exists());
        let primary = profile.join(STORE).join("point-a.gspoint");
        let reserve = profile.join(STORE).join("point-b.gspoint");
        assert_eq!(fs::read(&primary)?, RELEASE_RECEIPT);
        assert_eq!(fs::read(&reserve)?, RELEASE_RECEIPT);
        // 0.5.2: what goes out for comparison is the stored receipt itself
        let opened = open();
        assert_eq!(opened.anchor().map(|anchor| anchor.stored_point().ok()), Some(Some(RELEASE_RECEIPT.to_vec())));
        drop(opened);
        fs::write(&primary, b"damaged")?;
        assert_eq!(height(open()), Some(4_134_220));
        assert_eq!(fs::read(&primary)?, b"damaged");
        fs::write(&reserve, b"damaged")?;
        assert!(matches!(open(), GpuPoint::Blocked(_)));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the offline 20480-block receipt and the next two public headers"]
    fn an_unwritable_anchor_preserves_the_committed_tip_until_retry() -> Result<(), Box<dyn Error>> {
        use std::os::windows::fs::OpenOptionsExt;
        let source = std::path::PathBuf::from(std::env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?);
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let now = 2_000_000_000;
        use gpu_point::store::Store;
        let mut store = Store::open(root)?;
        store.import_file(&source, now)?;
        let mut anchor = store.anchor(now)?;
        anchor.append(&fs::read(source.with_file_name("header-20481.bin"))?, now)?;
        let journal = root.join("anchor-a.log");
        let saved = fs::read(&journal)?;
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(&journal)?;
        let next = fs::read(source.with_file_name("header-20482.bin"))?;
        let refused = anchor.append(&next, now).err().ok_or("write lock allowed an append")?;
        assert_eq!(error_kind(&refused), Some("storage"));
        assert_eq!(anchor.point().tip().height, 20_481);
        assert_eq!(fs::read(&journal)?, saved);
        drop(anchor);
        drop(store);
        drop(held);
        let mut reopened = Store::open(root)?;
        let mut anchor = reopened.anchor(now)?;
        assert_eq!(anchor.point().tip().height, 20_481);
        anchor.append(&next, now)?;
        drop(anchor);
        drop(reopened);
        assert_eq!(Store::open(root)?.anchor(now)?.point().tip().height, 20_482);
        Ok(())
    }

    #[test]
    fn missing_both_generations_keeps_the_proof_requirement() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join(REQUIRED))?;
        assert!(matches!(GpuPoint::open(dir.path(), Net::Main, 2_000_000_000), GpuPoint::Blocked(_)));
        Ok(())
    }

    fn offline_settings(directory: &Path) -> super::super::Settings {
        use crate::{accept, net, node};
        node::Settings {
            net: Net::Main,
            data_dir: directory.into(),
            peers: vec![],
            record: vec![],
            point: crate::PointKind::Release,
            retired_points: None,
            tips: accept::Setup::of(Net::Main, directory),
            direct_post: false,
            tor_off: true,
            tor_bridges: String::new(),
            route: net::Route::Native,
            route_fixed: true,
            roll_after: None,
        }
    }

    #[cfg(not(target_os = "emscripten"))]
    #[test]
    fn busy_store_keeps_the_node_responsive_then_rechecks_in_the_same_run(
    ) -> Result<(), Box<dyn Error>> {
        use crate::{adapter::Event, node};
        use std::{sync::{atomic::AtomicBool, mpsc, Arc, Mutex}, time::Duration};
        let directory = tempfile::tempdir()?;
        let lease = gpu_point::store::Store::open(&directory.path().join(STORE))?;
        let settings = offline_settings(directory.path());
        let view = Arc::new(Mutex::new(node::View::default()));
        let worker_view = view.clone();
        let (send, recv) = mpsc::sync_channel(4);
        let events = send.clone();
        let worker = std::thread::spawn(move || node::run(settings, worker_view,
            Arc::new(AtomicBool::new(false)), events, recv));
        let (reply, answer) = mpsc::sync_channel(1);
        send.send(Event::CheckpointControl { request: r#"{"action":"status"}"#.into(), reply })
            .map_err(|_| "node stopped before status")?;
        let status: Value = serde_json::from_str(&answer.recv_timeout(Duration::from_secs(5))??)?;
        assert_eq!(status.pointer("/gpu_point/state").and_then(Value::as_str), Some("waiting"));
        {
            let pending = view.lock().map_err(|_| "view poisoned before release")?;
            assert!(pending.wallet_status().selected.is_none());
            assert!(!pending.ready && pending.failed.is_none() && pending.peers == 0);
        }
        drop(lease);
        // No receipt was installed. Once the lease is released the next attempt
        // must reject the empty store before it starts any network worker.
        worker.join().map_err(|_| "startup thread panicked")?;
        let final_view = view.lock().map_err(|_| "view poisoned after reopening")?;
        assert!(final_view.failed.as_deref().is_some_and(|why| why.contains("no verified GPU point")));
        assert!(final_view.wallet_status().selected.is_none());
        Ok(())
    }

    #[test]
    fn damaged_point_stops_the_node_before_network_and_wallet_readiness(
    ) -> Result<(), Box<dyn Error>> {
        use fly_paycore_chain_port::ChainFeed;
        use crate::node;
        use std::sync::{atomic::AtomicBool, mpsc, Arc, Mutex};
        let directory = tempfile::tempdir()?;
        fs::write(directory.path().join(INPUT), b"damaged")?;
        let settings = offline_settings(directory.path());
        let view = Arc::new(Mutex::new(node::View {
            ready: true,
            selected: true,
            ..Default::default()
        }));
        let (send, recv) = mpsc::sync_channel(1);
        let mut feed = crate::feed::Feed::new(view.clone(), send.clone());
        node::run(
            settings,
            view.clone(),
            Arc::new(AtomicBool::new(false)),
            send,
            recv,
        );
        let report: Value = serde_json::from_str(&feed.checkpoint_control(r#"{"action":"status"}"#)?)?;
        assert_eq!(report.pointer("/gpu_point/state"), Some(&json!("error")));
        let reason = feed.problem().ok_or("expected terminal reason")?;
        assert_eq!(report.pointer("/gpu_point/error"), Some(&json!(reason)));
        assert_eq!(feed.checkpoint_control(r#"{"action":"apply"}"#), Err(reason));
        let view = view.lock().map_err(|_| "view poisoned")?;
        assert!(!view.ready && !view.selected);
        assert!(view.wallet_status().selected.is_none());
        assert!(view
            .failed
            .as_ref()
            .is_some_and(|reason| reason.starts_with("ZeroRisk point rejected")));
        Ok(())
    }

    #[test]
    #[cfg(not(target_os = "emscripten"))]
    #[ignore = "uses the offline early GPU_POINT_FIXTURE receipt"]
    fn historic_point_outside_the_retained_headers_never_selects_a_wallet_tip(
    ) -> Result<(), Box<dyn Error>> {
        let source = std::env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?;
        let dir = tempfile::tempdir()?;
        fs::copy(source, dir.path().join(INPUT))?;
        let now = 2_000_000_000;
        let mut point = GpuPoint::open(dir.path(), Net::Main, now);
        let baked = fly_chain_headers::baked_point(Net::Main).ok_or("missing release point")?;
        let (chain, _) = HeaderChain::open(dir.path(), Net::Main, baked.record)
            .map_err(|why| format!("cannot open baked point: {why:?}"))?;
        point.advance(&chain, now);
        assert!(!point.ready_for(&chain));
        let status = point.report(&chain);
        assert_eq!(status.get("state").and_then(Value::as_str), Some("awaiting_overlap"));
        assert_eq!(status.get("selected_start_height").and_then(Value::as_u64), Some(chain.start().height()));
        assert!(status.get("anchor_height").and_then(Value::as_u64).is_some_and(|h| h < chain.start().height()));
        assert!(point
            .pending_reason(&chain)
            .is_some_and(|why| why.contains("common verified headers") && why.contains("Load a verified point")));
        Ok(())
    }

    #[test]
    #[cfg(not(target_os = "emscripten"))]
    #[ignore = "uses the offline GPU_POINT_FIXTURE receipt"]
    fn real_point_survives_restart_with_spare_and_missing_input() -> Result<(), Box<dyn Error>> {
        let source = std::env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?;
        let dir = tempfile::tempdir()?;
        let input = dir.path().join(INPUT);
        fs::copy(source, &input)?;
        let now = 2_000_000_000;
        let first = GpuPoint::open(dir.path(), Net::Main, now);
        let tip = first
            .anchor()
            .ok_or("fixture rejected")?
            .point()
            .tip()
            .clone();
        drop(first);
        let store = dir.path().join(STORE);
        assert!(store.join("point-a.gspoint").is_file());
        assert!(store.join("point-b.gspoint").is_file());
        fs::remove_file(&input)?;
        fs::write(store.join("point-a.gspoint"), b"damaged")?;
        let second = GpuPoint::open(dir.path(), Net::Main, now);
        assert_eq!(second.anchor().ok_or("spare rejected")?.point().tip(), &tip);
        drop(second);
        fs::write(store.join("point-b.gspoint"), b"damaged")?;
        assert!(matches!(GpuPoint::open(dir.path(), Net::Main, now), GpuPoint::Blocked(_)),
            "a previously enrolled profile must stay blocked when both copies are damaged");
        assert!(dir.path().join(REQUIRED).is_dir());
        fs::rename(&store, dir.path().join("unavailable-store"))?;
        assert!(matches!(
            GpuPoint::open(dir.path(), Net::Main, now),
            GpuPoint::Blocked(why) if why.contains("restore the point file")
        ));
        Ok(())
    }
}
