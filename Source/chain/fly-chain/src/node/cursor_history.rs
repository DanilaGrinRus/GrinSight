//! Exact applied cursors from a previously verified branch. Only the chain
//! owner records them, before replacing that branch. A saved archive alone
//! says nothing about the origin of a wallet cursor above the current tip.
use crate::follow::{CursorRecovery, Follow};
use fly_chain_headers::{chain::{HeaderChain, MAX_REORG}, Net};
use fly_paycore_chain_port::Tip;
use grin_core::{core::hash::HashWriter, ser::Writer};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

const FILE_NAME: &str = "wallet-cursor-history-v1";
const LEGACY_MAGIC: &[u8; 8] = b"GSCURSOR";
const MAGIC: &[u8; 8] = b"GSCURS02";
const BRANCHES: usize = 4;
const FILE_LIMIT: u64 = 192 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Branch {
    archive: Tip,
    shared: Option<Tip>,
    first: u64,
    hashes: Vec<[u8; 32]>,
}

#[derive(Default)]
pub(super) struct CursorHistory(Vec<Branch>);

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid wallet cursor history")
}

fn fixed<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
    let mut value = [0; N];
    bytes.read_exact(&mut value)?;
    Ok(value)
}

fn read_tip(bytes: &mut &[u8]) -> io::Result<Tip> {
    Ok(Tip { height: u64::from_be_bytes(fixed(bytes)?), hash: fixed(bytes)? })
}

fn write_tip(bytes: &mut Vec<u8>, tip: Tip) {
    bytes.extend_from_slice(&tip.height.to_be_bytes());
    bytes.extend_from_slice(&tip.hash);
}

fn checksum(bytes: &[u8]) -> io::Result<[u8; 32]> {
    let mut writer = HashWriter::default();
    writer.write_fixed_bytes(bytes).map_err(io::Error::other)?;
    writer.into_hash().as_bytes().try_into().map_err(|_| invalid())
}

impl CursorHistory {
    pub(super) fn open(dir: &Path, net: Net) -> io::Result<Self> {
        let file = match File::open(dir.join(FILE_NAME)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > FILE_LIMIT {
            return Err(invalid());
        }
        let (mut bytes, sum) = bytes.split_last_chunk::<32>().ok_or_else(invalid)?;
        let actual = checksum(bytes)?;
        let magic = fixed::<8>(&mut bytes)?;
        if *sum != actual || (&magic != MAGIC && &magic != LEGACY_MAGIC)
            || fixed::<32>(&mut bytes)? != net.genesis_hash() {
            return Err(invalid());
        }
        let [count] = fixed::<1>(&mut bytes)?;
        if usize::from(count) > BRANCHES {
            return Err(invalid());
        }
        let mut branches = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let archive = read_tip(&mut bytes)?;
            let shared = if &magic == LEGACY_MAGIC {
                None
            } else {
                match fixed::<1>(&mut bytes)? {
                    [0] => None,
                    [1] => Some(read_tip(&mut bytes)?),
                    _ => return Err(invalid()),
                }
            };
            let first = u64::from_be_bytes(fixed(&mut bytes)?);
            let len = u16::from_be_bytes(fixed(&mut bytes)?);
            if first < archive.height || len == 0 || u64::from(len) > MAX_REORG
                || shared.is_some_and(|tip| tip.height < archive.height || tip.height.checked_add(1) != Some(first))
                || first.checked_add(u64::from(len).saturating_sub(1)).is_none() {
                return Err(invalid());
            }
            let hashes = (0..len).map(|_| fixed::<32>(&mut bytes)).collect::<io::Result<Vec<_>>>()?;
            branches.push(Branch { archive, shared, first, hashes });
        }
        if !bytes.is_empty() {
            return Err(invalid());
        }
        Ok(Self(branches))
    }

    fn save(dir: &Path, net: Net, branches: &[Branch]) -> io::Result<()> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&net.genesis_hash());
        bytes.push(u8::try_from(branches.len()).map_err(|_| invalid())?);
        for branch in branches {
            write_tip(&mut bytes, branch.archive);
            bytes.push(u8::from(branch.shared.is_some()));
            if let Some(shared) = branch.shared {
                write_tip(&mut bytes, shared);
            }
            bytes.extend_from_slice(&branch.first.to_be_bytes());
            bytes.extend_from_slice(&u16::try_from(branch.hashes.len()).map_err(|_| invalid())?.to_be_bytes());
            for hash in &branch.hashes {
                bytes.extend_from_slice(hash);
            }
        }
        let sum = checksum(&bytes)?;
        bytes.extend_from_slice(&sum);
        let mut next = tempfile::NamedTempFile::new_in(dir)?;
        next.write_all(&bytes)?;
        next.as_file().sync_all()?;
        next.persist(dir.join(FILE_NAME)).map_err(|error| error.error)?;
        fly_chain_headers::chain::sync_directory(dir)
    }

    pub(super) fn before_switch(&mut self, dir: &Path, chain: &HeaderChain, follow: Option<&Follow>,
        shared: u64, replacing_height: u64) -> io::Result<()> {
        let Some(follow) = follow.filter(|old| old.on_chain(chain)) else { return Ok(()) };
        let archive = follow.archive_tip();
        let applied = follow.header().height;
        if replacing_height >= applied {
            return Ok(());
        }
        let shared = if shared >= archive.height {
            let hash = chain.hash_at(shared).ok_or_else(invalid)?;
            Some(Tip { height: shared, hash })
        } else {
            None
        };
        let first = match shared {
            Some(tip) => tip.height.checked_add(1).ok_or_else(invalid)?,
            None => archive.height.max(chain.start().height()).max(replacing_height.saturating_add(1))
                .max(applied.saturating_sub(MAX_REORG.saturating_sub(1))),
        };
        if first > applied || applied.saturating_sub(first) >= MAX_REORG {
            return Err(invalid());
        }
        let hashes = (first..=applied).map(|height| chain.hash_at(height).ok_or_else(invalid))
            .collect::<io::Result<Vec<_>>>()?;
        let branch = Branch { archive, shared, first, hashes };
        let mut combined = vec![branch.clone()];
        combined.extend(self.0.iter().filter(|old| **old != branch).take(BRANCHES.saturating_sub(1)).cloned());
        Self::save(dir, chain.net(), &combined)?;
        self.0 = combined;
        Ok(())
    }

    pub(super) fn recovery(&self, cursor: Option<Tip>, chain: &HeaderChain) -> Option<CursorRecovery> {
        let cursor = cursor?;
        self.0.iter().find_map(|branch| {
            let index = usize::try_from(cursor.height.checked_sub(branch.first)?).ok()?;
            if branch.hashes.get(index) != Some(&cursor.hash) {
                return None;
            }
            let evidence = match branch.shared {
                Some(ancestor) => CursorRecovery::Shared {
                    cursor, ancestor, former_next: *branch.hashes.first()?,
                },
                None => CursorRecovery::DisplacedArchive { cursor, archive: branch.archive },
            };
            evidence.matches(cursor, chain).then_some(evidence)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow::Got;
    use fly_chain_headers::{hash_bytes, testkit::TestChain};
    use fly_chain_state::testkit::{Source, Temp};
    use fly_paycore_chain_port::{Step, Unknown};
    use std::net::SocketAddr;
    use std::time::{Duration, Instant};

    fn verified(dir: &Path, chain: &TestChain, head: usize) -> Result<HeaderChain, String> {
        let (mut verified, _) = HeaderChain::open(dir, Net::Automated, &chain.record(14))
            .map_err(|error| format!("{error:?}"))?;
        let headers = chain.headers.get(15..=head).ok_or("test header range")?;
        verified.offer(headers, 2_000_000_000).map_err(|error| error.to_string())?;
        assert_eq!(usize::try_from(verified.tip().height), Ok(head));
        Ok(verified)
    }

    fn apply(dir: &Path, chain: &HeaderChain, source: &Source, through: u64) -> Result<Follow, String> {
        let mut follow = Follow::open(dir, source.collect(), chain).map_err(|error| format!("{error:?}"))?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 1));
        let mut now = Instant::now();
        while follow.header().height < through {
            let asked = follow.plan(now, chain, &[peer]);
            let (sender, height, _) = asked.first().ok_or("next block request")?;
            let block = source.blocks.get(usize::try_from(*height).map_err(|error| error.to_string())?)
                .ok_or("test block")?;
            assert_eq!(follow.arrived(*sender, block.clone(), chain), Got::Taken);
            now = now.checked_add(Duration::from_secs(1)).ok_or("test clock")?;
        }
        assert_eq!(follow.header().height, through);
        Ok(follow)
    }

    #[test]
    fn wallet_cursor_from_the_second_archive_survives_restart_and_a_return_to_the_first() -> Result<(), String> {
        let mut source = Source::thin(40);
        let a = TestChain::from_headers(source.headers());
        let profile = Temp::new("repeated-branch-cursor-history");
        let primary = Temp::new("first-active-archive");
        let staged = Temp::new("second-active-archive");
        let shorter = Temp::new("shorter-selected-header-tail");
        let mut history = CursorHistory::default();

        let old = verified(&primary.0, &a, 24)?;
        let first = apply(&primary.0, &old, &source, 24)?;
        let a_archive = first.archive_tip();
        let a_cursor = Tip { height: 24, hash: hash_bytes(first.header()) };
        // No claim that the lower header view is already the canonical
        // successor: model a candidate height after the fork-choice check.
        history.before_switch(&profile.0, &old, Some(&first), 18, 22)
            .map_err(|error| error.to_string())?;
        drop(first);
        drop(old);
        let earlier_a = verified(&shorter.0, &a, 22)?;
        let mut follow_a = apply(&shorter.0, &earlier_a, &source, 22)?;
        assert_eq!(history.recovery(Some(a_cursor), &earlier_a), None);
        drop(earlier_a);

        source.branch(18, 26);
        let b = TestChain::from_headers(source.headers());
        let old = verified(&staged.0, &b, 24)?;
        let second = apply(&staged.0, &old, &source, 24)?;
        let b_archive = second.archive_tip();
        let b_cursor = Tip { height: 24, hash: hash_bytes(second.header()) };
        assert_eq!(a_archive.height, b_archive.height);
        assert_ne!(a_archive.hash, b_archive.hash);
        assert_eq!(history.recovery(Some(a_cursor), &old),
            Some(CursorRecovery::DisplacedArchive { cursor: a_cursor, archive: a_archive }));
        assert_eq!(history.recovery(Some(b_cursor), &old), None,
            "the former primary archive cannot identify a high cursor on the active staged branch");

        history.before_switch(&profile.0, &old, Some(&second), 18, 22)
            .map_err(|error| error.to_string())?;
        drop(second);
        drop(old);
        drop(history);

        let history = CursorHistory::open(&profile.0, Net::Automated).map_err(|error| error.to_string())?;
        let selected = verified(&shorter.0, &a, 22)?;
        let unrelated = Tip { height: 24, hash: [0; 32] };
        assert_eq!(history.recovery(Some(a_cursor), &selected), None);
        assert_eq!(history.recovery(Some(unrelated), &selected), None);
        let old_cursor = history.recovery(Some(b_cursor), &selected);
        assert_eq!(old_cursor, Some(CursorRecovery::DisplacedArchive { cursor: b_cursor, archive: b_archive }));
        assert_eq!(follow_a.step_with_recovery(Some(b_cursor), &selected, false, old_cursor), Err(Unknown));
        assert_eq!(follow_a.step_with_recovery(Some(b_cursor), &selected, true, old_cursor),
            Ok(Step::Reanchor(a_archive)));
        Ok(())
    }

    #[test]
    fn a_shorter_branch_over_the_same_archive_rolls_back_the_exact_old_cursor_after_restart() -> Result<(), String> {
        let mut source = Source::thin(40);
        let former = TestChain::from_headers(source.headers());
        let profile = Temp::new("shorter-branch-wallet-cursor");
        let old_files = Temp::new("former-branch");
        let new_files = Temp::new("shorter-selected-branch");
        let earlier_files = Temp::new("incomplete-former-branch");
        let old = verified(&old_files.0, &former, 28)?;
        let applied = apply(&old_files.0, &old, &source, 28)?;
        let archive = applied.archive_tip();
        let cursor = Tip { height: 28, hash: hash_bytes(applied.header()) };

        let mut history = CursorHistory::default();
        // Model the verified replacement from the fork chooser at height 26.
        history.before_switch(&profile.0, &old, Some(&applied), 22, 26)
            .map_err(|error| error.to_string())?;
        drop(history);
        let history = CursorHistory::open(&profile.0, Net::Automated).map_err(|error| error.to_string())?;
        let earlier_former = verified(&earlier_files.0, &former, 26)?;
        assert_eq!(history.recovery(Some(cursor), &earlier_former), None,
            "the pending switch cannot unwind a wallet while the former branch is selected");

        source.branch(22, 20);
        let replacement = TestChain::from_headers(source.headers());
        let selected = verified(&new_files.0, &replacement, 26)?;
        let mut follow = apply(&new_files.0, &selected, &source, 26)?;
        assert_eq!(follow.archive_tip(), archive, "the archive survives the switch");
        let unrelated = Tip { height: cursor.height, hash: [0; 32] };
        assert_eq!(history.recovery(Some(unrelated), &selected), None);
        let evidence = history.recovery(Some(cursor), &selected);
        assert_eq!(follow.step_with_recovery(Some(unrelated), &selected, true, evidence), Err(Unknown));
        assert_eq!(follow.step_with_recovery(Some(cursor), &selected, false, evidence), Err(Unknown));
        assert_eq!(follow.step_with_recovery(Some(cursor), &selected, true, evidence),
            Ok(Step::Rollback { to: 22 }));
        Ok(())
    }

    #[test]
    fn absent_or_damaged_wallet_cursor_history_does_not_supply_evidence() -> io::Result<()> {
        let profile = Temp::new("wallet-cursor-history-invalid");
        assert!(CursorHistory::open(&profile.0, Net::Automated)?.0.is_empty());
        CursorHistory::save(&profile.0, Net::Automated, &[])?;
        assert!(CursorHistory::open(&profile.0, Net::Automated)?.0.is_empty());
        assert!(matches!(CursorHistory::open(&profile.0, Net::Test), Err(error) if error.kind() == io::ErrorKind::InvalidData));
        let archive = Tip { height: 80, hash: [7; 32] };
        let mut legacy = LEGACY_MAGIC.to_vec();
        legacy.extend_from_slice(&Net::Automated.genesis_hash());
        legacy.push(1);
        write_tip(&mut legacy, archive);
        legacy.extend_from_slice(&100u64.to_be_bytes());
        legacy.extend_from_slice(&1u16.to_be_bytes());
        legacy.extend_from_slice(&[8; 32]);
        let sum = checksum(&legacy)?;
        legacy.extend_from_slice(&sum);
        std::fs::write(profile.0.join(FILE_NAME), legacy)?;
        assert!(CursorHistory::open(&profile.0, Net::Automated)?.0 == vec![
            Branch { archive, shared: None, first: 100, hashes: vec![[8; 32]] },
        ]);
        std::fs::write(profile.0.join(FILE_NAME), b"incomplete")?;
        assert!(matches!(CursorHistory::open(&profile.0, Net::Automated), Err(error) if error.kind() == io::ErrorKind::InvalidData));
        Ok(())
    }
}
