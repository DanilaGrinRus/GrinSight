//! Select and retire the two pre-handoff prefix slots without replacing two files in place.
use super::{atomic, compact, index, invalid, routing, snapshot, write_routing, Replay};
use fly_chain_headers::{chain::sync_directory, Net};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const PREFIX: &str = "autonomous-prefix-v1";
const ALTERNATE: &str = "autonomous-prefix-v1-alternate";
const COMPETING: &str = "autonomous-prefix-v1-competing";
const ROUTE: &str = "autonomous-prefix-route-v1";
const RESTART: &str = "autonomous-index-restarted-v1";

fn choice(dir: &Path) -> io::Result<bool> {
    Ok(routing(dir, ROUTE, false, |raw| match raw {
        b"0" => Ok(false),
        b"1" => Ok(true),
        _ => Err(invalid("invalid genesis prefix route")),
    })?
    .unwrap_or(false))
}

pub(super) fn prefix_dir(dir: &Path) -> io::Result<PathBuf> {
    Ok(dir.join(if choice(dir)? { ALTERNATE } else { PREFIX }))
}

pub(super) fn present(dir: &Path) -> io::Result<bool> {
    for sub in [PREFIX, ALTERNATE] {
        let folder = dir.join(sub);
        if compact::exists(&folder.join(index::INDEX))?
            || compact::exists(&folder.join(index::SNAPSHOT))?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn open_prefix(dir: &Path, net: Net) -> io::Result<Option<(index::Index, Vec<u8>)>> {
    let initial = Replay::new(net)?;
    index::Index::open(
        &prefix_dir(dir)?,
        net,
        snapshot::entry(initial.verifier.tip()),
    )
}

pub(super) fn stage_new(
    dir: &Path,
    replay: &Replay,
) -> io::Result<(tempfile::TempDir, index::Index)> {
    let stage = tempfile::Builder::new()
        .prefix("preparing-genesis-")
        .tempdir_in(dir)?;
    let index = index::Index::create(
        stage.path(),
        replay.net,
        snapshot::entry(replay.verifier.tip()),
        &snapshot::encode(replay)?,
    )?;
    Ok((stage, index))
}

pub(super) fn archive(dir: &Path, folder: &Path) -> io::Result<()> {
    if !compact::exists(folder)? {
        return Ok(());
    }
    let archive = tempfile::Builder::new()
        .prefix("previous-genesis-")
        .tempdir_in(dir)?
        .keep();
    fs::rename(folder, archive.join(PREFIX))?;
    sync_directory(&archive)?;
    sync_directory(dir)
}

fn publish(stage: tempfile::TempDir, dir: &Path, target: &Path) -> io::Result<()> {
    // The staging object remains responsible for its own directory on error.
    fs::rename(stage.path(), target)?;
    sync_directory(dir)
}

pub(super) fn publish_initial(dir: &Path, stage: tempfile::TempDir) -> io::Result<()> {
    let target = prefix_dir(dir)?;
    if compact::exists(&target)? {
        fs::remove_dir(&target)?;
    }
    publish(stage, dir, &target)
}

pub(super) fn competing_dir(dir: &Path) -> PathBuf {
    dir.join(COMPETING)
}

pub(super) fn reset_competing(dir: &Path) -> io::Result<()> {
    remove_files(&competing_dir(dir))
}

pub(super) fn stage_competing(dir: &Path, stage: tempfile::TempDir) -> io::Result<()> {
    let target = competing_dir(dir);
    reset_competing(dir)?;
    if compact::exists(&target)? {
        fs::remove_dir(&target)?;
    }
    publish(stage, dir, &target)
}

pub(super) fn publish_competing(dir: &Path) -> io::Result<()> {
    let second = !choice(dir)?;
    let target = dir.join(if second { ALTERNATE } else { PREFIX });
    remove_files(&target)?;
    if compact::exists(&target)? {
        fs::remove_dir(&target)?;
    }
    fs::rename(competing_dir(dir), target)?;
    sync_directory(dir)?;
    write_routing(dir, ROUTE, if second { b"1" } else { b"0" })?;
    let inactive = dir.join(if second { PREFIX } else { ALTERNATE });
    remove_files(&inactive)
}

fn remove_files(folder: &Path) -> io::Result<()> {
    if !compact::exists(folder)? {
        return Ok(());
    }
    for name in [
        index::INDEX,
        index::SNAPSHOT,
        "autonomous-verifier-v1.bin.next",
    ] {
        compact::unlink_file(&folder.join(name))?;
    }
    Ok(())
}

pub(super) fn retire_prefix(dir: &Path) -> io::Result<()> {
    for sub in [PREFIX, ALTERNATE, COMPETING] {
        remove_files(&dir.join(sub))?;
    }
    for name in [ROUTE, "autonomous-prefix-route-v1.copy"] {
        compact::unlink_file(&dir.join(name))?;
    }
    sync_directory(dir)
}

pub(super) fn restart(dir: &Path) -> io::Result<()> {
    atomic(dir, RESTART, b"1")?;
    for sub in [PREFIX, ALTERNATE] {
        archive(dir, &dir.join(sub))?;
    }
    retire_prefix(dir)
}

pub(super) fn was_restarted(dir: &Path) -> io::Result<bool> {
    compact::exists(&dir.join(RESTART))
}
