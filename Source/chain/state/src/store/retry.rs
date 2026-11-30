//! Crash ordering for a restart of the collector, under the state file lock.
use grin_core::core::{hash::Hashed, BlockHeader};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::Path;

pub(super) const LIMIT: usize = 3;
pub(super) type Attempts = Vec<BTreeSet<SocketAddr>>;

pub(super) const LOG: &str = "state-retries-v1.log";
pub(super) const PENDING: &str = "state-retries-v1.pending";
const STAGE: &str = "state-retries-v1.new";
const MAX_LOG: u64 = 64 * 1024;

fn identity(header: &BlockHeader) -> String {
    format!("FLYRETRY1 {} {}", header.height, grin_util::ToHex::to_hex(&header.hash()))
}

pub(super) fn read(dir: &Path, name: &str, header: &BlockHeader) -> io::Result<Option<Attempts>> {
    let file = match File::open(dir.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid archive retry log");
    let mut text = String::new();
    file.take(MAX_LOG.saturating_add(1)).read_to_string(&mut text)?;
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_LOG {
        return Err(invalid());
    }
    let mut lines = text.lines();
    if lines.next() != Some(identity(header).as_str()) {
        return Ok(None);
    }
    let mut attempts = Attempts::new();
    for line in lines {
        if attempts.len() >= LIMIT {
            return Err(invalid());
        }
        let (_, peers) = line.split_once(':').filter(|(attempt, _)| {
            attempt.parse::<usize>().ok() == attempts.len().checked_add(1)
        }).ok_or_else(invalid)?;
        let peers = peers.split_ascii_whitespace().map(str::parse)
            .collect::<Result<BTreeSet<SocketAddr>, _>>().map_err(|_| invalid())?;
        attempts.push(peers);
    }
    if attempts.is_empty() {
        return Err(invalid());
    }
    Ok(Some(attempts))
}

/// Charge the attempt on disk before truncating any collected segments.
pub(super) fn stage(dir: &Path, header: &BlockHeader, attempts: &Attempts) -> io::Result<()> {
    let path = dir.join(STAGE);
    if let Err(error) = fs::remove_file(&path) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    let mut file = File::create_new(&path)?;
    writeln!(file, "{}", identity(header))?;
    for (index, peers) in attempts.iter().enumerate() {
        write!(file, "{}:", index.saturating_add(1))?;
        for peer in peers {
            write!(file, " {peer}")?;
        }
        writeln!(file)?;
    }
    if file.metadata()?.len() > MAX_LOG {
        return Err(io::Error::other("archive retry log exceeds its size limit"));
    }
    file.sync_all()?;
    drop(file);
    fs::rename(path, dir.join(PENDING))?;
    sync_directory(dir)
}

/// Publish the journal only after the truncation was synced.
pub(super) fn commit(dir: &Path) -> io::Result<()> {
    fs::rename(dir.join(PENDING), dir.join(LOG))?;
    sync_directory(dir)
}

fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(all(unix, not(target_os = "emscripten")))]
    File::open(dir)?.sync_all()?;
    let _ = dir;
    Ok(())
}
