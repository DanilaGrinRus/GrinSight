//! The points of `base.gszkr` files this wallet holds, and which one is in
//! force. A file is kept only after its receipt and parts were checked, and
//! every file is checked again at each start.
//!
//! No choice is written down. A point is in force while its block is on the
//! header chain the wallet has checked itself, and that chain never begins at
//! a point. So a crash cannot leave half a choice, and after a switch to
//! another branch the point below the fork is in force again by itself.
use crate::bulk_peers;
use crate::files::{exists, read_whole, store};
use base_point::{BasePoint, Refused, MAX_FILE};
use fly_chain_headers::chain::{redirected, HeaderChain};
use grin_core::core::BlockHeader;
use grin_util::ToHex;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

mod boundary;
mod exchange;
mod source_text;
mod import;
#[cfg(test)]
mod live;
mod point;
mod share;
pub(super) use boundary::Boundary;
pub(super) use point::Point;
pub(super) use share::Exchange;

const DIR: &str = "base-point-v1";
const SUFFIX: &str = ".gszkr";
/// A point that contradicts the coins of the network: kept, never used.
const ASIDE: &str = ".gszkr.refused";
/// The one in force, the one before it, and one that waits.
const KEEP: usize = 3;

/// Another program holds a file for the moment: worth another try.
pub(super) fn in_use(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
        || cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))
}

/// A directory of the profile, not a link to another place.
pub(super) fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || redirected(&metadata) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "redirected directory of the profile"));
    }
    Ok(())
}

type Open = fn(&[u8]) -> Result<BasePoint, Refused>;

/// What the wallet's own chain has at a height.
pub(super) enum Own {
    Header(Box<BlockHeader>),
    /// Not reached yet, or the chain is being switched.
    NotYet,
    /// The chain begins above it: nothing to compare with.
    Below,
}

pub(super) fn own(chain: &HeaderChain, height: u64) -> io::Result<Own> {
    if chain.switch_pending() || height > chain.tip().height {
        return Ok(Own::NotYet);
    }
    if height < chain.start().height() {
        return Ok(Own::Below);
    }
    Ok(chain.header_at(height)?.map_or(Own::NotYet, |header| Own::Header(Box::new(header))))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Place {
    InForce,
    WaitingHeaders,
    AheadOfClock,
    OtherBranch,
    BelowStart,
}

fn place(point: &BasePoint, own: Own, now: u64) -> Place {
    match own {
        Own::Header(header) if !point.is_block(&header) => Place::OtherBranch,
        Own::Header(_) if point.is_ahead(now) => Place::AheadOfClock,
        Own::Header(_) => Place::InForce,
        Own::NotYet if point.is_ahead(now) => Place::AheadOfClock,
        Own::NotYet => Place::WaitingHeaders,
        Own::Below => Place::BelowStart,
    }
}

/// Why a file was not taken. Nothing on the disk has changed.
#[derive(Debug)]
pub(super) enum NotTaken {
    Refused(Refused),
    /// The receipt says something else than the source did.
    Described,
    /// Another block of the wallet's own chain stands at its height.
    OtherBranch,
    /// The one in force has at least as much work.
    NotBetter,
    Storage(io::Error),
}

struct Held {
    boundary: Boundary,
    /// `None` for the one built into the program.
    file: Option<PathBuf>,
}

pub(super) struct Base {
    dir: PathBuf,
    open: Open,
    /// Most work first.
    held: Vec<Held>,
    /// Names of the points put aside, so that no source brings them again.
    aside: Vec<[u8; 32]>,
    /// Files that cannot be read or no longer pass. They are left alone.
    pub(super) damaged: usize,
}

impl Base {
    pub(super) fn load(root: &Path, built_in: Option<&[u8]>) -> io::Result<Self> {
        Self::load_with(root, built_in, BasePoint::open)
    }

    fn load_with(root: &Path, built_in: Option<&[u8]>, open: Open) -> io::Result<Self> {
        let mut base = Self { dir: root.join(DIR), open, held: Vec::new(), aside: Vec::new(), damaged: 0 };
        if let Some(bytes) = built_in {
            // `verify-point` checks the file before a release. Should a wrong one
            // slip through, the owner can still bring a point.
            match base.check(bytes) {
                Ok(boundary) => base.insert(Held { boundary, file: None }),
                Err(why) => {
                    fly_debug_log::dlog!(Chain, Warn, "the built-in point is refused: {why}");
                    base.damaged = base.damaged.saturating_add(1);
                }
            }
        }
        if let Err(error) = base.read() {
            if in_use(&error) {
                return Err(error);
            }
            // what cannot be read must not take the other points away
            fly_debug_log::dlog!(Chain, Warn, "the folder of points cannot be read: {}", error.kind());
            base.damaged = base.damaged.saturating_add(1);
        }
        Ok(base)
    }

    fn read(&mut self) -> io::Result<()> {
        if !exists(&self.dir)? {
            return Ok(());
        }
        check_directory(&self.dir)?;
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if let Some(digest) = name.strip_suffix(ASIDE) {
                self.aside.extend(grin_util::from_hex(digest).ok().and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()));
                continue;
            }
            if !name.ends_with(SUFFIX) {
                continue;
            }
            let boundary = match read_whole(&path, MAX_FILE) {
                Ok(Some(bytes)) => self.check(&bytes).ok(),
                Ok(None) => continue,
                Err(error) if in_use(&error) => return Err(error),
                Err(_) => None,
            };
            match boundary {
                Some(boundary) => self.insert(Held { boundary, file: Some(path) }),
                None => self.damaged = self.damaged.saturating_add(1),
            }
        }
        Ok(())
    }

    /// Whether the point of this name was put aside. The built-in one never is:
    /// there is nothing behind it.
    fn put_aside(&mut self, digest: &[u8; 32]) -> bool {
        let Some(at) = self.held.iter().position(|held| held.boundary.digest() == *digest && held.file.is_some()) else {
            return false;
        };
        let held = self.held.remove(at);
        if let Some(file) = held.file {
            // should this fail, the next start finds the same contradiction
            let _ = fs::rename(&file, self.dir.join(format!("{}{ASIDE}", digest.to_hex())));
        }
        self.aside.push(*digest);
        true
    }

    fn check(&self, bytes: &[u8]) -> Result<Boundary, Refused> {
        Boundary::new((self.open)(bytes)?).ok_or(Refused::Kernels)
    }

    /// The bytes of a held file, if they are still the same ones.
    pub(super) fn file(&self, digest: &[u8; 32], built_in: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
        let Some(held) = self.held.iter().find(|held| held.boundary.digest() == *digest) else {
            return Ok(None);
        };
        let bytes = match &held.file {
            Some(path) => read_whole(path, MAX_FILE)?,
            None => built_in.map(<[u8]>::to_vec),
        };
        Ok(bytes.filter(|bytes| Sha256::digest(bytes).as_slice() == digest))
    }

    pub(super) fn digests(&self) -> Vec<[u8; 32]> {
        self.held.iter().map(|held| held.boundary.digest()).chain(self.aside.iter().copied()).collect()
    }

    /// Their blocks are replayed with the outputs kept: the two best points,
    /// and the last one, which is there when the others are not on the chain.
    pub(super) fn heights(&self) -> [Option<u64>; 3] {
        let height = |held: &Held| held.boundary.header().height;
        let last = self.held.get(2..).and_then(<[Held]>::last);
        [self.held.first().map(height), self.held.get(1).map(height), last.map(height)]
    }

    fn insert(&mut self, new: Held) {
        if self.holds(&new.boundary.digest()) {
            return;
        }
        let at = self.held.partition_point(|held| held.boundary.point().work() >= new.boundary.point().work());
        self.held.insert(at, new);
    }

    /// Whether this very file is here already, by its SHA-256.
    pub(super) fn holds(&self, digest: &[u8; 32]) -> bool {
        self.held.iter().any(|held| held.boundary.digest() == *digest)
    }

    pub(super) fn in_force(&self, own: impl Fn(u64) -> io::Result<Own>, now: u64) -> io::Result<Option<&Boundary>> {
        for held in &self.held {
            if place(held.boundary.point(), own(held.boundary.point().height())?, now) == Place::InForce {
                return Ok(Some(&held.boundary));
            }
        }
        Ok(None)
    }

    /// What to say when no point is in force: the best one that can still come
    /// into force, or else the best one of another branch.
    pub(super) fn waiting(&self, own: impl Fn(u64) -> io::Result<Own>, now: u64) -> io::Result<Option<(&Boundary, Place)>> {
        let mut foreign = None;
        for held in &self.held {
            match place(held.boundary.point(), own(held.boundary.point().height())?, now) {
                Place::InForce => return Ok(None),
                Place::OtherBranch => foreign = foreign.or(Some((&held.boundary, Place::OtherBranch))),
                at => return Ok(Some((&held.boundary, at))),
            }
        }
        Ok(foreign)
    }

    /// Take a file from outside. It is written only when everything that can
    /// be checked now has passed; a point the chain has not reached waits.
    pub(super) fn offer(
        &mut self,
        bytes: &[u8],
        described: Option<(u64, [u8; 32], u64)>,
        own: impl Fn(u64) -> io::Result<Own>,
        now: u64,
    ) -> Result<Place, NotTaken> {
        let boundary = self.check(bytes).map_err(NotTaken::Refused)?;
        let point = boundary.point();
        if described.is_some_and(|said| said != (point.height(), point.hash(), point.work())) {
            return Err(NotTaken::Described);
        }
        let at = place(point, own(point.height()).map_err(NotTaken::Storage)?, now);
        if at == Place::OtherBranch {
            return Err(NotTaken::OtherBranch);
        }
        if self.holds(&point.digest()) {
            return Ok(at);
        }
        let better = self.in_force(&own, now).map_err(NotTaken::Storage)?.is_none_or(|had| point.work() > had.point().work());
        if !better {
            return Err(NotTaken::NotBetter);
        }
        let name = format!("{}{SUFFIX}", point.digest().to_hex());
        let write = || {
            fs::create_dir_all(&self.dir)?;
            check_directory(&self.dir)?;
            store(&self.dir, &name, bytes, true)
        };
        write().map_err(NotTaken::Storage)?;
        // the owner brought it once more: it is tried again
        self.aside.retain(|digest| *digest != point.digest());
        let file = self.dir.join(&name);
        self.insert(Held { boundary, file: Some(file.clone()) });
        self.prune(&file, own, now);
        Ok(at)
    }

    /// Drop what is no longer of use: a file goes only when a better one is in
    /// force. A failure costs disk space and nothing else.
    fn prune(&mut self, new: &Path, own: impl Fn(u64) -> io::Result<Own>, now: u64) {
        let states: Vec<_> = self.held.iter()
            .map(|held| own(held.boundary.point().height()).map(|own| place(held.boundary.point(), own, now)).ok())
            .collect();
        let mut keep: Vec<usize> = Vec::new();
        keep.extend(self.held.iter().position(|held| held.file.as_deref() == Some(new)));
        // while none is in force, the lowest is the one the chain reaches first
        if !states.contains(&Some(Place::InForce)) {
            keep.extend(self.held.iter().rposition(|held| held.file.is_some()));
        }
        for wanted in [Some(Place::InForce), None] {
            keep.extend((0..self.held.len()).filter(|at| wanted.is_none() || states.get(*at).copied().flatten() == wanted));
        }
        let mut chosen: Vec<usize> = Vec::new();
        for at in keep {
            if chosen.len() < KEEP && !chosen.contains(&at) {
                chosen.push(at);
            }
        }
        let mut at = 0;
        self.held.retain(|held| {
            let stays = chosen.contains(&at) || held.file.is_none();
            at = at.saturating_add(1);
            if let (false, Some(file)) = (stays, &held.file) {
                let _ = fs::remove_file(file);
            }
            stays
        });
    }
}

#[cfg(test)]
mod tests;
