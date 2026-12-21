//! A local recursive receipt authenticates headers. The node continues to use its
//! ordinary peers, archive, block bodies and public tip selection.
use fly_chain_headers::{chain::HeaderChain, Net};
use gpu_point::{anchor::Anchor, store::Store};
use serde_json::{json, Value};
use std::{fs, io, path::Path};

pub(super) const INPUT: &str = "zerorisk.gspoint";
const STORE: &str = "gpu-point";
// Kept outside the two generations so losing the store cannot silently
// downgrade an enrolled profile to the ordinary bootstrap.
const REQUIRED: &str = "zerorisk-required-v1";
pub(crate) static RELEASE_RECEIPT: &[u8] = include_bytes!("GrinSight-Mainnet-4149868.gsz");
pub(crate) static RELEASE_HISTORY: &[u8] = include_bytes!("GrinSight-Mainnet-4149868.gsk51");
pub(crate) static RELEASE_KERNELS: &[u8] = include_bytes!("GrinSight-Mainnet-4149868.gskpoint");

pub(super) mod history;
mod migration;
mod pair;
pub(super) mod pins;
pub(super) use pair::RELEASE_HASH;
pub(crate) use pair::VerifiedPair;
#[cfg(test)]
pub(crate) use pair::{OLD_M3, OLD_M5};
#[cfg(test)]
mod migration_tests;

const PAIRED: &str = "paired-4149868";
const USER_M3: &str = "imported-m3";
pub(super) const HEIGHT: u64 = 4_149_868;

pub(super) enum Companion {
    Upgrading(std::path::PathBuf),
    Bound(Box<VerifiedPair>),
}

pub(super) enum GpuPoint {
    Absent,
    Blocked(String),
    // A verified reference for the import worker only. No selected anchor,
    // wallet readiness or permission to publish until the owner repairs it.
    Recovering { basis: Box<VerifiedPair>, height: u64 },
    Active {
        anchor: Box<Anchor<'static>>,
        companion: Companion,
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

/// A directory marker is intentionally kept outside the two receipt banks.
/// Neither a missing store nor a fallback to old unpaired bytes drops the gate.
fn enroll(marker: &Path) -> io::Result<()> {
    if !exists(marker)? {
        fs::create_dir(marker)?;
    }
    Store::check_directory(marker)?;
    fly_chain_headers::chain::sync_directory(
        marker
            .parent()
            .ok_or_else(|| io::Error::other("missing marker parent"))?,
    )
}

/// Prepare both banks off to the side. The only publication is one directory
/// rename after the M3, M5 and both fresh journals are durable.
fn install_release_store(
    dir: &Path,
    storage: &Path,
    prior: Option<&Anchor<'_>>,
    now: u64,
    mut progress: impl FnMut(u64) -> bool,
) -> io::Result<()> {
    pins::check(RELEASE_RECEIPT, pins::M3)?;
    fs::create_dir_all(dir)?;
    let stage = tempfile::Builder::new()
        .prefix(".zerorisk-install-")
        .tempdir_in(dir)?;
    {
        let mut store = Store::open(stage.path())?;
        let staged = store.stage_pair(RELEASE_RECEIPT, prior, now, &mut progress)?;
        history::bootstrap(stage.path(), staged.base_point(), prior.is_none(), now)?;
    }
    let reopened = Store::open(stage.path())?.resume_pair(None, RELEASE_RECEIPT, now, progress)?;
    if prior.is_some_and(|old| reopened.point().tip() != old.point().tip()) {
        return Err(io::Error::other("ZeroRisk migration changed the verified tip"));
    }
    drop(reopened);
    fly_chain_headers::chain::sync_directory(stage.path())?;
    match fs::rename(stage.path(), storage) {
        Ok(()) => fly_chain_headers::chain::sync_directory(dir),
        // A concurrent clean install still has to pass normal reopening.
        Err(_) if prior.is_none() && exists(storage)? => Ok(()),
        Err(error) => Err(error),
    }
}

/// A cheap rejection before staging. The staged M3 must independently
/// prove every field of this header before the new generation is published.
fn reaches_release(old: &Anchor<'_>) -> io::Result<bool> {
    Ok(old
        .verified_header_at(HEIGHT)?
        .is_some_and(|header| fly_chain_headers::hash_bytes(&header) == pair::RELEASE_HASH))
}

fn migrate(
    dir: &Path,
    old: &Anchor<'_>,
    now: u64,
    mut progress: impl FnMut(u64) -> bool,
) -> io::Result<(Anchor<'static>, VerifiedPair)> {
    let root = dir.join(STORE);
    Store::check_directory(&root)?;
    let storage = root.join(PAIRED);
    if !exists(&storage)? {
        install_release_store(&root, &storage, Some(old), now, &mut progress)?;
    }
    let anchor = Store::open(&storage)?.resume_pair(None, RELEASE_RECEIPT, now, progress)?;
    if anchor.point().tip() != old.point().tip() {
        return Err(io::Error::other(
            "ZeroRisk migration did not preserve the verified tip",
        ));
    }
    let pair = history::release_pair(anchor.base_point(), now)?;
    enroll(&dir.join(REQUIRED).join(PAIRED))?;
    Ok((anchor, pair))
}

impl Companion {
    fn upgrade(&mut self, anchor: &mut Anchor<'static>, now: u64) -> io::Result<()> {
        if let Self::Upgrading(dir) = self {
            if reaches_release(anchor)? {
                let (replacement, verified) = migrate(dir, anchor, now, |_| true)?;
                *anchor = replacement;
                *self = Self::Bound(Box::new(verified));
            }
        }
        Ok(())
    }

    fn advance(
        &mut self,
        anchor: &mut Anchor<'static>,
        selected: &HeaderChain,
        now: u64,
    ) -> io::Result<gpu_point::anchor::Progress> {
        // Retry a publication error at the same tip, before the previous
        // journal can move beyond a staged suffix.
        if !selected.switch_pending() {
            self.upgrade(anchor, now)?;
        }
        let progress = anchor.maintain_selected(selected, now)?;
        if !selected.switch_pending() && anchor.point().tip().height >= HEIGHT {
            self.upgrade(anchor, now)?;
            if matches!(self, Self::Upgrading(_)) {
                // Different branch at H. Keep the old journal and allow
                // normal header selection to find a common ancestor.
                return Ok(gpu_point::anchor::Progress::NeedsRebase);
            }
        }
        Ok(progress)
    }
}

/// Only inspect the old banks when migration preserved an actual selection.
pub(super) fn previous_bases(root: &Path) -> io::Result<Vec<gpu_point::resume::VerifiedPoint>> {
    Store::check_directory(root)?;
    if !exists(&root.join(PAIRED))?
        || !fs::read_dir(root)?.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("selected-"))
        })
    {
        return Ok(Vec::new());
    }
    let store = Store::open(root)?;
    if !store.receipt_banks()?.iter().any(|b| b == pair::OLD_M3) {
        return Ok(Vec::new());
    }
    pins::previous_profile()?;
    let base = gpu_point::resume::VerifiedPoint::open(pair::OLD_M3)
        .map_err(|_| io::Error::other("invalid legacy M3"))?;
    Ok(vec![base])
}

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
        matches!(self, Self::Active { .. } | Self::Recovering { .. })
    }

    pub(super) fn recovering(&self) -> bool {
        matches!(self, Self::Recovering { .. })
    }

    pub(super) fn finish_recovery(&mut self, dir: &Path, now: u64) -> io::Result<()> {
        if self.recovering() {
            let recovered = Self::load(dir, Net::Main, now, &mut false, |_| true)?;
            if recovered.anchor().is_none() || recovered.pair().is_none() {
                return Err(io::Error::other("ZeroRisk recovery still needs a compatible pair"));
            }
            *self = recovered;
        }
        Ok(())
    }

    pub(super) fn anchor(&self) -> Option<&gpu_point::anchor::Anchor<'static>> {
        match self {
            Self::Active { anchor, .. } => Some(anchor),
            _ => None,
        }
    }

    pub(super) fn pair(&self) -> Option<&VerifiedPair> {
        match self {
            Self::Recovering { basis, .. } => Some(basis),
            Self::Active {
                companion: Companion::Bound(pair),
                ..
            } => Some(pair),
            _ => None,
        }
    }

    pub(super) fn incompatible_release(&self, selected: &HeaderChain) -> bool {
        matches!(self, Self::Active { companion: Companion::Upgrading(_), .. })
            && !selected.switch_pending()
            && selected.hash_at(HEIGHT).is_some_and(|hash| hash != pair::RELEASE_HASH)
    }

    pub(super) fn release_basis(&self, dir: &Path) -> bool {
        self.anchor().is_some_and(|a| pair::release(a.base_point()))
            && self.public_basis(dir)
    }

    /// Explicit local imports never become publishable by coincidence.
    pub(super) fn public_basis(&self, dir: &Path) -> bool {
        !self.recovering() && self.pair().is_some()
            && matches!(exists(&dir.join(INPUT)), Ok(false))
            && matches!(exists(&dir.join(REQUIRED).join(USER_M3)), Ok(false))
            && history::public_origin(dir).unwrap_or(false)
    }

    pub(super) fn pair_required(&self) -> bool {
        matches!(
            self,
            Self::Recovering { .. } | Self::Active {
                companion: Companion::Bound(_) | Companion::Upgrading(_),
                ..
            }
        )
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

    fn load(
        dir: &Path,
        net: Net,
        now: u64,
        allow_release: &mut bool,
        mut progress: impl FnMut(u64) -> bool,
    ) -> io::Result<Self> {
        let input = dir.join(INPUT);
        let storage = dir.join(STORE);
        let supplied = exists(&input)?;
        let required = dir.join(REQUIRED);
        let enrolled = exists(&required)?;
        if supplied && !exists(&storage)? {
            let bytes = history::read(&input, gpu_point::resume::MAX_POINT_BYTES)?;
            pins::check(&bytes, pins::M3)?;
        }
        if !supplied && !exists(&storage)? {
            if enrolled {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the verified ZeroRisk store is missing; restore the point file",
                ));
            }
            if net == Net::Main && *allow_release {
                install_release_store(dir, &storage, None, now, &mut progress)?;
            } else {
                return Ok(Self::Absent);
            }
        }
        *allow_release = false;
        if net != Net::Main {
            return Err(io::Error::other("ZeroRisk points require Grin Mainnet"));
        }
        Net::Main.enter();
        pins::check(RELEASE_RECEIPT, pins::M3)?;
        if enrolled {
            Store::check_directory(&required)?;
        }
        if exists(&storage)? {
            Store::check_directory(&storage)?;
        }
        let migrated = storage.join(PAIRED);
        let paired = required.join(PAIRED);
        let imported = required.join(USER_M3);
        let switched = exists(&migrated)?;
        let mandatory = switched || exists(&paired)?;
        for marker in [&paired, &imported] {
            if exists(marker)? {
                Store::check_directory(marker)?;
            }
        }
        if let Some(point) = migration::open(dir, now, &mut progress)? {
            return Ok(point);
        }
        let store = Store::open(if switched { &migrated } else { &storage })?;
        let source = supplied.then_some(input.as_path());
        // Filter before choosing between banks. Do not let an unrecognized
        // .gspoint install itself, even on a first start or a recovery.
        let mut anchor = if mandatory {
            store.resume_pair(source, RELEASE_RECEIPT, now, &mut progress)?
        } else {
            let banks = store.receipt_banks()?;
            if banks.is_empty() && source.is_none() {
                // Keep the original empty-store diagnosis after a busy lease.
                // There is no receipt to verify and no recovery input.
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no verified GPU point; load a point file",
                ));
            }
            if banks.iter().any(|b| b == RELEASE_RECEIPT) || banks.is_empty() {
                store.resume_pair(source, RELEASE_RECEIPT, now, &mut progress)?
            } else if banks.iter().any(|b| b == pair::OLD_M3) {
                // Only a profile already containing this exact release may
                // replay it. Never install the legacy file from outside.
                let old = VerifiedPair::previous_profile(now)?;
                store.resume_pair(None, old.export_bytes().0, now, &mut progress)?
            } else {
                // Recognize a superseded profile, never use its headers for
                // consensus. Leave both banks and all old journals untouched.
                if !banks.iter().any(|b| migration::superseded(b)) {
                    return Err(io::Error::other("no recognized ZeroRisk generation"));
                }
                return migration::pinned(dir, now, progress);
            }
        };
        if !enrolled {
            enroll(&required)?;
        }
        // Even a byte-identical explicit import is not a publication grant.
        // Record its provenance before the one-shot input can be removed.
        if supplied && !exists(&imported)? {
            enroll(&imported)?;
        }
        let companion = if pair::release(anchor.base_point()) {
            let verified = history::release_pair(anchor.base_point(), now)?;
            if !exists(&paired)? {
                enroll(&paired)?;
            }
            Companion::Bound(Box::new(verified))
        } else if mandatory {
            return Err(io::Error::other(
                "required ZeroRisk pair missing; restore the matching receipt",
            ));
        } else if !pair::legacy(anchor.base_point()) {
            return Err(io::Error::other("unexpected ZeroRisk receipt"));
        } else if reaches_release(&anchor)? {
            let (replacement, verified) = migrate(dir, &anchor, now, progress)?;
            anchor = replacement;
            Companion::Bound(Box::new(verified))
        } else {
            // Wait for the normal header path to prove the overlap.
            Companion::Upgrading(dir.to_owned())
        };
        Ok(Self::Active {
            anchor: Box::new(anchor),
            companion,
            phase: "checking",
            error: None,
        })
    }

    pub(super) fn advance(&mut self, selected: &HeaderChain, now: u64) {
        if let Self::Active {
            anchor,
            phase,
            error,
            companion,
        } = self
        {
            use gpu_point::anchor::Progress;
            let advancement = companion.advance(anchor, selected, now);
            match advancement {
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
    }

    pub(super) fn ready_for(&self, selected: &HeaderChain) -> bool {
        match self {
            Self::Absent => true,
            Self::Blocked(_) | Self::Recovering { .. } => false,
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
            Self::Recovering { height, .. } => json!({
                "state":"error","pair_required":true,"kernel_history_needed":height,
                "error":migration::recovery_message(*height),
            }),
            Self::Active {
                anchor,
                phase,
                error,
                companion,
            } => json!({
                "proof_kind": match companion {
                    Companion::Bound(_) => "m3_m5",
                    Companion::Upgrading(_) => "awaiting_pair_overlap",
                },
                "pair_required": self.pair_required(),
                "pair_height": self.pair().map(|p| p.header().height),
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
            Self::Recovering { height, .. } => Some(migration::recovery_message(*height)),
            Self::Active { anchor, phase: "catching_up", .. } => Some(format!(
                "Waiting for verified headers to catch up with the saved ZeroRisk anchor (selected block {}, anchor block {}).",
                selected.tip().height, anchor.point().tip().height
            )),
            Self::Active {
                anchor,
                phase,
                ..
            } if *phase == "awaiting_overlap" => Some(format!(
                "ZeroRisk anchor at block {} needs common verified headers with the selected chain (blocks {} to {}). Load a verified point with overlapping headers or restore the matching journal.",
                anchor.point().tip().height, selected.start().height(), selected.tip().height
            )),
            Self::Active { anchor, phase, error, .. } => Some(format!(
                "ZeroRisk anchor at block {}, selected tip {}: {}",
                anchor.point().tip().height,
                selected.tip().height,
                error.as_ref().map(ToString::to_string).unwrap_or_else(|| (*phase).to_owned())
            )),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{error::Error, fs};

    fn copy_release_input(dir: &Path) -> Result<(), Box<dyn Error>> {
        let source = std::env::var_os("GPU_POINT_MODERN_FIXTURE").ok_or("GPU_POINT_MODERN_FIXTURE")?;
        fs::copy(source, dir.join(INPUT))?;
        pins::check(&fs::read(dir.join(INPUT))?, pins::M3)?;
        Ok(())
    }

    #[test]
    #[ignore = "uses the offline GPU_POINT_FIXTURE and GPU_POINT_NEWER receipts"]
    fn retired_file_choice_rejects_unpinned_gpu_receipts_before_enrollment(
    ) -> Result<(), Box<dyn Error>> {
        use gpu_point::resume::VerifiedPoint;
        Net::Main.enter();
        for (key, height) in [("GPU_POINT_FIXTURE", 40), ("GPU_POINT_NEWER", 20_480)] {
            let dir = tempfile::tempdir()?;
            let input = dir.path().join(INPUT);
            let bytes = fs::read(std::env::var_os(key).ok_or(key)?)?;
            // A genuine historical receipt is not an authorized fresh import.
            let point = VerifiedPoint::open(&bytes).map_err(|e| e.to_string())?;
            assert_eq!(point.tip().height, height);
            fs::write(&input, &bytes)?;
            assert!(matches!(
                GpuPoint::open(dir.path(), Net::Main, 2_000_000_000),
                GpuPoint::Blocked(why) if why == "unrecognized ZeroRisk artifact SHA-256"
            ));
            assert!(!dir.path().join(STORE).try_exists()?);
            assert!(!dir.path().join(REQUIRED).try_exists()?);
            assert!(fs::read(input)? == bytes);
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses the offline GPU_POINT_MODERN_FIXTURE receipt"]
    fn clock_correction_reopens_the_same_profile_in_one_start() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        copy_release_input(dir.path())?;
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
            assert_eq!(point.anchor().ok_or("missing anchor")?.point().tip().height, HEIGHT);
            assert_eq!(point.pair().ok_or("missing pair")?.header().height, HEIGHT);
            assert!(dir.path().join(REQUIRED).exists());
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires GRINSIGHT_M3_TAIL covering 4144220..4149869"]
    fn replay_serves_status_and_stops_without_losing_the_suffix() -> Result<(), Box<dyn Error>> {
        use crate::node::{self, Event};
        use std::{sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex}, time::{Duration, Instant}};
        let dir = tempfile::tempdir()?;
        // Only an existing profile may continue from this old generation.
        let root = dir.path().join(STORE);
        Store::open(&root)?.install_at(OLD_M3, 2_000_000_000)?;
        assert!(GpuPoint::open(dir.path(), Net::Main, 2_000_000_000).anchor().is_some());
        let journal = migration_tests::append_m3_tail(&root)?;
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
        assert!(!root.join(PAIRED).try_exists()?);
        let reopen = Instant::now();
        let anchor = GpuPoint::open(dir.path(), Net::Main, 2_000_000_000);
        let tip = anchor.anchor().ok_or("no recovered anchor")?.point().tip();
        assert_eq!(tip.height, HEIGHT + 1);
        assert_eq!(anchor.pair().ok_or("missing upgraded pair")?.header().height, HEIGHT);
        assert_eq!(before, fs::read(&journal)?);
        eprintln!("reopened at {} in {:?}", tip.height, reopen.elapsed());
        Ok(())
    }

    #[test]
    #[ignore = "uses the offline GPU_POINT_MODERN_FIXTURE receipt"]
    fn retired_file_choice_uses_the_same_gpu_startup_checks_as_release() -> Result<(), Box<dyn Error>> {
        use crate::PointKind;
        let dir = tempfile::tempdir()?;
        copy_release_input(dir.path())?;
        let gpu = GpuPoint::open(dir.path(), Net::Main, 2_000_000_000);
        assert!(gpu.anchor().is_some());
        assert!(!gpu.release_basis(dir.path()));
        let select = |kind, record: Vec<u8>| -> io::Result<_> {
            let mut settings = offline_settings(dir.path());
            settings.record = record;
            settings.point = kind;
            let path = super::super::gpu_archive::startup(&mut settings, &gpu)?;
            Ok((path, settings.point))
        };
        // Both origins must validate the ordinary record. An explicit import
        // cannot grant the fresh-install exception for the release point.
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

    /// Exercise the verifier on changes to the result, proof and context.
    #[test]
    fn a_changed_byte_anywhere_in_the_built_in_point_is_refused() -> Result<(), Box<dyn Error>> {
        use gpu_point::resume::{PointError, VerifiedPoint};
        Net::Main.enter();
        let point = VerifiedPoint::open(RELEASE_RECEIPT).map_err(|e| e.to_string())?;
        assert_eq!(point.tip().height, 4_149_868);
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

    #[test]
    fn explicit_release_import_never_becomes_a_public_source() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join(INPUT), RELEASE_RECEIPT)?;
        let open = || GpuPoint::open(root, Net::Main, 2_000_000_000);
        let point = open();
        assert!(point.pair().is_some() && !point.public_basis(root));
        drop(point);
        fs::remove_file(root.join(INPUT))?;
        let reopened = open();
        assert!(reopened.pair().is_some() && !reopened.public_basis(root));
        Ok(())
    }

    #[test]
    fn release_receipt_bootstraps_both_generations_only_once() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let profile = directory.path().join("chain");
        let now = 2_000_000_000;
        let open = || GpuPoint::open(&profile, Net::Main, now);
        let height = |point: GpuPoint| point.anchor().map(|anchor| anchor.point().tip().height);
        assert_eq!(height(open()), Some(4_149_868));
        assert!(profile.join(REQUIRED).is_dir());
        assert!(!profile.join(INPUT).exists());
        let primary = profile.join(STORE).join("point-a.gspoint");
        let reserve = profile.join(STORE).join("point-b.gspoint");
        assert_eq!(fs::read(&primary)?, RELEASE_RECEIPT);
        assert_eq!(fs::read(&reserve)?, RELEASE_RECEIPT);
        // The exported receipt must match the stored bytes exactly.
        let opened = open();
        assert_eq!(opened.anchor().map(|anchor| anchor.stored_point().ok()), Some(Some(RELEASE_RECEIPT.to_vec())));
        drop(opened);
        fs::write(&primary, b"damaged")?;
        assert_eq!(height(open()), Some(4_149_868));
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

    pub(in crate::node) fn offline_settings(directory: &Path) -> super::super::Settings {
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
    #[ignore = "uses the offline GPU_POINT_MODERN_FIXTURE receipt"]
    fn historic_point_outside_the_retained_headers_never_selects_a_wallet_tip(
    ) -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let now = 2_000_000_000;
        Store::open(&dir.path().join(STORE))?.install_at(OLD_M3, now)?;
        let mut point = GpuPoint::open(dir.path(), Net::Main, now);
        assert_eq!(point.anchor().ok_or("missing old anchor")?.point().tip().height, 4_144_219);
        let modern = tempfile::tempdir()?;
        copy_release_input(modern.path())?;
        let record = GpuPoint::open(modern.path(), Net::Main, now)
            .anchor().ok_or("missing release anchor")?
            .verified_start_record().ok_or("missing release context")?;
        let (chain, _) = HeaderChain::open(dir.path(), Net::Main, &record)
            .map_err(|why| format!("cannot open verified release point: {why:?}"))?;
        assert_eq!(chain.start().height(), HEIGHT);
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
    #[ignore = "uses the offline GPU_POINT_MODERN_FIXTURE receipt"]
    fn real_point_survives_restart_with_spare_and_missing_input() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let input = dir.path().join(INPUT);
        copy_release_input(dir.path())?;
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
