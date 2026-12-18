//! A header receipt supplies no UTXO data. Bind the archive's complete
//! header and its coinbase maturity window to the selected chain.
use fly_chain_headers::chain::HeaderChain;
use grin_core::core::BlockHeader;
use std::{io, path::PathBuf};

pub(super) fn binds_archive(chain: &HeaderChain, archive: &BlockHeader) -> bool {
    let floor = super::maturity_floor(archive.height);
    !chain.switch_pending()
        && chain.hash_at(floor).is_some()
        && matches!(chain.header_at(archive.height), Ok(Some(header)) if header == *archive)
}

fn selected_dir(root: &std::path::Path, hash: [u8; 32]) -> PathBuf {
    let id: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    root.join(format!("selected-{id}"))
}

fn retained_headers(directory: &std::path::Path) -> io::Result<bool> {
    use fly_chain_headers::chain::{FILE_NAME, NEXT_FILE_NAME};
    let mut saved = false;
    for name in [FILE_NAME, NEXT_FILE_NAME, "headers.lock"] {
        match std::fs::symlink_metadata(directory.join(name)) {
            Ok(meta) if !meta.is_file() || redirected(&meta) => {
                return Err(io::Error::other("redirected ZeroRisk header file"));
            }
            Ok(meta) if name == FILE_NAME => saved = meta.len() != 0,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(saved)
}

/// A migrated selection can contain the only local maturity window before
/// the archive. Authenticate the old M3 and inspect its file read-only. Never
/// rebase, truncate or select an unrelated cache merely because of its name.
fn previous_selection(
    root: &std::path::Path,
    pair: &super::zerorisk::VerifiedPair,
) -> Option<(PathBuf, Vec<u8>)> {
    use fly_chain_headers::{checkpoint, hash_bytes, Net};
    for base in super::zerorisk::previous_bases(root).ok()? {
        let directory = selected_dir(root, base.endpoint().header_hash());
        if !std::fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir() && !redirected(&m))
            || !retained_headers(&directory).unwrap_or(false)
        {
            continue;
        }
        let Some(record) = base.checkpoint_record() else {
            continue;
        };
        let Ok(start) = checkpoint::check(&record, Net::Main) else {
            continue;
        };
        let h = pair.header();
        let compatible = HeaderChain::inspect_published(
            &directory,
            start,
            h.total_difficulty().to_num(),
            hash_bytes(h),
            |selected| matches!(selected.header_at(h.height), Ok(Some(header)) if header == *h),
        );
        if compatible == Ok(true) {
            return Some((directory, record));
        }
    }
    None
}

// An archive or waypoint may need headers preceding the receipt even if
// the ordinary header file is missing. Never move it to a new base.
fn has_saved_context(root: &std::path::Path) -> io::Result<bool> {
    for path in [
        fly_chain_headers::chain::NEXT_FILE_NAME,
        fly_chain_state::store::FILE_NAME,
        fly_chain_state::blocks::FILE_NAME,
        super::STAGED_ARCHIVE,
        super::rolling::ROLLED_ARCHIVE,
        fly_paycore_chain_port::bootstrap::WAYPOINT_DIRECTORY,
    ] {
        if root.join(path).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A fresh installation may collect headers from the release receipt.
/// Eligibility for PIBD is decided later on the verified chain only.
pub(super) fn startup(
    settings: &mut super::Settings,
    gpu: &super::zerorisk::GpuPoint,
) -> io::Result<PathBuf> {
    let ordinary = &settings.data_dir;
    if settings.point.built_in() {
        if let Some(anchor) = gpu.anchor() {
            let original = anchor.point().endpoint();
            let root = ordinary.join("gpu-point");
            let directory = selected_dir(&root, original.header_hash());
            let already_selected = match std::fs::symlink_metadata(&directory) {
                Ok(meta) if !meta.is_dir() || redirected(&meta) => {
                    return Err(io::Error::other("redirected ZeroRisk header directory"))
                }
                Ok(_) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            if ordinary
                .join(fly_chain_headers::chain::FILE_NAME)
                .try_exists()?
            {
                return Ok(ordinary.clone());
            }
            let normal = fly_chain_headers::checkpoint::check(&settings.record, settings.net)
                .map_err(|_| io::Error::other("invalid release header record"))?;
            let retained = already_selected && retained_headers(&directory)?;
            if !retained {
                if let Some((dir, record)) =
                    gpu.pair().and_then(|pair| previous_selection(&root, pair))
                {
                    settings.record = record;
                    settings.point = crate::PointKind::ZeroRisk;
                    return Ok(dir);
                }
            }
            let can_seed = original.height() < normal.height()
                || original.height()
                    <= super::maturity_floor(super::archive_height(anchor.point().tip().height));
            let fresh_release = !retained
                && !can_seed
                && settings.net == fly_chain_headers::Net::Main
                && original.height() == super::zerorisk::HEIGHT
                && original.header_hash() == super::zerorisk::RELEASE_HASH
                && gpu.release_basis(ordinary)
                && !has_saved_context(ordinary)?;
            if retained || can_seed || fresh_release {
                if let Some(record) = anchor.verified_start_record() {
                    if !already_selected {
                        std::fs::create_dir(&directory)?;
                    }
                    settings.record = record;
                    settings.point = crate::PointKind::ZeroRisk;
                    return Ok(directory);
                }
            }
        }
    }
    Ok(ordinary.clone())
}

#[derive(Default)]
pub(super) struct MaturityRetry(Option<([u8; 32], std::time::Instant)>);

impl MaturityRetry {
    fn stable(&mut self, now: std::time::Instant, tip: Option<[u8; 32]>) -> bool {
        match (self.0, tip) {
            (Some((hash, since)), Some(current)) if hash == current => {
                now.saturating_duration_since(since) >= std::time::Duration::from_secs(5)
            }
            _ => {
                self.0 = tip.map(|hash| (hash, now));
                false
            }
        }
    }

    pub(super) fn needed(&mut self, node: &super::Node, now: std::time::Instant) -> bool {
        let tip = node.chain.tip();
        let floor = super::maturity_floor(super::archive_height(tip.height));
        let short =
            node.archive_wait.as_ref().is_some_and(|w| {
                w.earliest_required == floor && w.release.is_some_and(|h| h <= floor)
            }) && node.chain.start().height() > floor
                && !node.chain.switch_pending()
                && !node.file_trouble
                && node.recovery.is_none()
                && node.fetch.is_none()
                && node.follow.is_none()
                && node.rolling.is_none()
                && node.caught_up();
        self.stable(now, short.then_some(tip.hash))
    }
}

fn redirected(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fly_chain_headers::{testkit::TestChain, Net};

    #[test]
    fn maturity_retry_needs_a_stable_short_tip_and_resets_on_progress() {
        use std::time::{Duration, Instant};
        let mut retry = MaturityRetry::default();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        assert!(!retry.stable(now, Some([1; 32])));
        assert!(!retry.stable(at(4), Some([1; 32])));
        assert!(!retry.stable(at(5), Some([2; 32])));
        assert!(!retry.stable(at(9), None));
        assert!(!retry.stable(at(10), Some([2; 32])));
        assert!(retry.stable(at(15), Some([2; 32])));
    }

    #[test]
    fn fresh_release_uses_verified_history_without_displacing_saved_data(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use super::super::zerorisk::{tests::offline_settings, GpuPoint, HEIGHT};
        use crate::PointKind;
        Net::Main.enter();
        let dir = tempfile::tempdir()?;
        let gpu = GpuPoint::open(dir.path(), Net::Main, 2_000_000_000);
        let mut settings = offline_settings(dir.path());
        settings.record = fly_chain_headers::baked_point(Net::Main)
            .ok_or("no record")?
            .record
            .into();
        let waypoint = dir
            .path()
            .join(fly_paycore_chain_port::bootstrap::WAYPOINT_DIRECTORY);
        std::fs::create_dir(&waypoint)?;
        assert_eq!(startup(&mut settings.clone(), &gpu)?, dir.path());
        std::fs::remove_dir(waypoint)?;
        let mut fresh = settings.clone();
        let selected = startup(&mut fresh, &gpu)?;
        assert_ne!(selected, dir.path());
        assert_eq!(fresh.point, PointKind::ZeroRisk);
        let (chain, _) =
            HeaderChain::open(&selected, Net::Main, &fresh.record).map_err(|e| format!("{e:?}"))?;
        assert_eq!(chain.start().height(), HEIGHT);
        assert!(!binds_archive(&chain, &chain.tip_header()));
        drop(chain);
        assert_eq!(startup(&mut settings.clone(), &gpu)?, selected);
        for kind in [PointKind::Own, PointKind::Genesis, PointKind::LocalGenesis] {
            let mut explicit = settings.clone();
            explicit.point = kind;
            assert_eq!(startup(&mut explicit, &gpu)?, dir.path());
        }
        let ordinary = HeaderChain::open(dir.path(), Net::Main, &settings.record)
            .map_err(|e| format!("{e:?}"))?;
        drop(ordinary);
        assert_eq!(startup(&mut settings, &gpu)?, dir.path());
        assert_eq!(settings.point, PointKind::Release);
        Ok(())
    }

    /// Offline acceptance for the eventual production artifact. Use complete
    /// consensus headers at proof height +1 and +2 from an independent node.
    #[test]
    #[ignore = "requires the modern final receipt and two Mainnet successor headers"]
    fn modern_receipt_follows_two_sync_rounds_and_reopens() -> Result<(), Box<dyn std::error::Error>>
    {
        use super::super::zerorisk::{GpuPoint, INPUT};
        use std::{
            env, fs,
            time::{SystemTime, UNIX_EPOCH},
        };
        let dir = tempfile::tempdir()?;
        let file = |key| env::var_os(key).ok_or_else(|| format!("missing {key}"));
        fs::copy(file("GPU_POINT_MODERN_FIXTURE")?, dir.path().join(INPUT))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut gpu = GpuPoint::open(dir.path(), Net::Main, now);
        let record = gpu
            .anchor()
            .ok_or("receipt rejected")?
            .verified_start_record()
            .ok_or("modern checkpoint context required")?;
        let headers = tempfile::tempdir()?;
        let (mut chain, _) = HeaderChain::open(headers.path(), Net::Main, &record)
            .map_err(|e| format!("opening verified test generation: {e:?}"))?;
        for key in ["GPU_POINT_NEXT_HEADER", "GPU_POINT_SECOND_HEADER"] {
            let next =
                fly_chain_headers::read_header(&fs::read(file(key)?)?).ok_or("invalid header")?;
            assert_eq!(next.height, chain.tip().height + 1);
            chain.offer(std::slice::from_ref(&next), now)?;
            assert_eq!(chain.tip_header(), &next);
            assert!(!gpu.ready_for(&chain));
            gpu.advance(&chain, now);
            assert!(gpu.ready_for(&chain));
        }
        drop(gpu);
        fs::remove_file(dir.path().join(INPUT))?;
        let mut reopened = GpuPoint::open(dir.path(), Net::Main, now);
        // Recovered header storage can trail the already committed anchor.
        // Wait for verified headers and keep the saved anchor across another restart.
        let rebuilt = tempfile::tempdir()?;
        let (mut catching_up, _) = HeaderChain::open(rebuilt.path(), Net::Main, &record)
            .map_err(|e| format!("reopening selected headers: {e:?}"))?;
        reopened.advance(&catching_up, now);
        assert!(!reopened.ready_for(&catching_up));
        assert_eq!(reopened.report(&catching_up)["state"], "catching_up");
        assert!(reopened
            .pending_reason(&catching_up)
            .is_some_and(|why| why.contains("catch up")));
        drop(reopened);
        let mut reopened = GpuPoint::open(dir.path(), Net::Main, now);
        assert_eq!(
            reopened
                .anchor()
                .ok_or("missing saved anchor")?
                .point()
                .tip(),
            chain.tip_header()
        );
        for height in chain.start().height() + 1..=chain.tip().height {
            let next = chain.header_at(height)?.ok_or("missing public header")?;
            catching_up.offer(&[next], now)?;
            reopened.advance(&catching_up, now);
            assert_eq!(
                reopened.ready_for(&catching_up),
                height == chain.tip().height
            );
        }
        reopened.advance(&chain, now);
        assert!(reopened.ready_for(&chain));
        assert_eq!(
            reopened
                .anchor()
                .ok_or("missing installed point")?
                .point()
                .tip(),
            chain.tip_header()
        );
        Ok(())
    }

    #[test]
    fn archive_needs_every_maturity_header_and_the_exact_selected_state(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut fixture = TestChain::new();
        fixture.mine(
            usize::try_from(fly_chain_headers::testkit::FIRST_START - fixture.tip().height)?,
            60,
        );
        let start = fixture.tip().height;
        let record = fixture.record(start);
        let maturity = grin_core::global::coinbase_maturity();
        fixture.mine(usize::try_from(maturity + 2)?, 60);
        let dir = tempfile::tempdir()?;
        let (mut selected, _) = HeaderChain::open(dir.path(), Net::Automated, &record)
            .map_err(|e| format!("opening test headers: {e:?}"))?;
        selected.offer(fixture.after(start), u64::MAX / 2)?;
        let first = selected
            .header_at(start)?
            .ok_or("starting header missing")?;
        assert!(!binds_archive(&selected, &first));
        assert!(binds_archive(&selected, fixture.tip()));
        let mut other = fixture.tip().clone();
        other.output_mmr_size += 1;
        assert!(!binds_archive(&selected, &other));
        Ok(())
    }
}
