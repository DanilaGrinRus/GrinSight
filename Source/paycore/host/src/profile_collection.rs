//! Explicit collection of known single-profile desktop folders.

use super::{
    claim, directory, invalid_path, legacy_host_running, link, lock, metadata, occupied_path,
    ownership, protect_profile, rename_absent, GuardRoots, Ownership, Pair,
};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_PROFILE_BYTES: u64 = 8 * 1024;
const MAX_COLLECTION_ENTRIES: usize = 128;
const PREFIX: &str = "wallet-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileStatus {
    Ready,
    Collected,
    GuardMissing,
    Ambiguous,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileCandidate {
    pub(crate) data: PathBuf,
    pub(crate) network: Option<String>,
    pub(crate) status: ProfileStatus,
    instance: Option<String>,
    resolved: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct CollectedProfile {
    pub(crate) profile: PathBuf,
    pub(crate) guard: GuardRoots,
}

#[derive(Clone)]
struct Locations {
    data_owner: PathBuf,
    data: Pair,
    guard_owner: PathBuf,
    guard: Pair,
}

pub(crate) struct ProfileSearch {
    locations: Locations,
    portable_data: Option<PathBuf>,
    pub(crate) candidates: Vec<ProfileCandidate>,
}

impl Locations {
    fn from_environment(os: &str) -> io::Result<Self> {
        let var = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        if os == "windows" {
            return Ok(Self::windows(
                &var("LOCALAPPDATA").ok_or_else(invalid_path)?,
            ));
        }
        let home = var("HOME");
        let child = |path: &str| home.as_ref().map(|home| home.join(path));
        let state = var("XDG_STATE_HOME")
            .or_else(|| child(".local/state"))
            .ok_or_else(invalid_path)?;
        let guard_owner = Pair::branded(&state, "grinsight-light", "grinsight");
        let data = match os {
            "macos" => Pair::branded(
                &child("Library/Application Support").ok_or_else(invalid_path)?,
                "GrinSightLight",
                "GrinSight",
            ),
            "linux" => {
                let share = var("XDG_DATA_HOME")
                    .or_else(|| child(".local/share"))
                    .ok_or_else(invalid_path)?;
                Pair::branded(&share, "grinsight-light", "grinsight")
            }
            _ => return Err(invalid_path()),
        };
        Ok(Self {
            data_owner: data.new.clone(),
            data,
            guard: guard_owner.child("guard"),
            guard_owner: guard_owner.new,
        })
    }

    fn windows(local: &Path) -> Self {
        let owner = Pair::branded(local, "GrinSightLight", "GrinSight");
        Self {
            data_owner: owner.new.clone(),
            data: owner.child("data"),
            guard: owner.child("guard"),
            guard_owner: owner.new,
        }
    }

    fn managed(&self) -> PathBuf {
        self.data.new.join("profiles")
    }

    // The folder name binds this collection to the journal of wallet 1.
    // Check the reserved location even if its vault is already missing.
    fn is_collection_anchor(&self, profile: &Path) -> bool {
        let Some(data) = profile.parent() else { return false };
        if !profile.file_name().is_some_and(|name| name == "profile")
            || !data.file_name().and_then(|name| name.to_str()).is_some_and(id)
        {
            return false;
        }
        let Some(parent) = data.parent() else { return false };
        let managed = self.managed();
        parent == managed || matches!((parent.canonicalize(), managed.canonicalize()),
            (Ok(actual), Ok(expected)) if actual == expected)
    }
}

fn id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn bounded(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || link(&meta) || meta.len() > limit {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(u64::try_from(bytes.len())
        .ok()
        .filter(|&len| len <= limit)
        .map(|_| bytes))
}

fn vault_network(profile: &Path) -> io::Result<Option<String>> {
    let path = profile.join("profile.json");
    let Some(bytes) = bounded(&path, MAX_PROFILE_BYTES)? else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    let Some(header) = value.as_object().filter(|header| header.len() == 10) else {
        return Ok(None);
    };
    let get = |name: &'static str| header.get(name);
    let string = |name| get(name).and_then(Value::as_str);
    let number = |name| get(name).and_then(Value::as_u64);
    let hex = |name: &'static str, len: std::ops::RangeInclusive<usize>| {
        string(name).is_some_and(|text| {
            len.contains(&text.len())
                && text.len().is_multiple_of(2)
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        })
    };
    if string("format") != Some("grinsight-fly-profile")
        || number("version") != Some(1)
        || string("kdf") != Some("scrypt")
        || !number("log_n").is_some_and(|n| (1..=20).contains(&n))
        || number("r") != Some(8)
        || number("p") != Some(1)
        || !hex("salt", 64..=64)
        || !hex("nonce", 48..=48)
        || !hex("sealed", 32..=512)
    {
        return Ok(None);
    }
    Ok(string("network")
        .filter(|name| matches!(*name, "main" | "test"))
        .map(str::to_owned))
}

fn journal_header(path: &Path, instance: &str, network: u8) -> io::Result<bool> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    if !meta.is_file() || link(&meta) || meta.len() < 176 {
        return Ok(false);
    }
    let mut prefix = [0; 60];
    File::open(path)?.read_exact(&mut prefix)?;
    let id = prefix
        .get(44..)
        .unwrap_or_default()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(prefix.starts_with(b"FLYJRNL1\x01\x00")
        && prefix.get(10..12) == Some(&[network, 0])
        && id == instance)
}

fn journal_instance(profile: &Path, network: &str) -> io::Result<Option<String>> {
    let mut found = None;
    let network = if network == "main" { 1 } else { 2 };
    // One profile names one live vault. Do not guess which ID is encrypted
    // in the vault if this directory also contains a copied journal.
    for (index, item) in fs::read_dir(profile)?.enumerate() {
        if index >= MAX_COLLECTION_ENTRIES {
            return Ok(None);
        }
        let item = item?;
        let name = item.file_name();
        let Some(candidate) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX))
            .filter(|name| id(name))
        else {
            continue;
        };
        if found.is_some() || !directory(&item.path())? {
            return Ok(None);
        }
        let mut has_journal = false;
        for file in fs::read_dir(item.path())?.take(MAX_COLLECTION_ENTRIES) {
            let file = file?;
            let name = file.file_name();
            let generation = name
                .to_str()
                .and_then(|name| name.strip_prefix("journal-"))
                .and_then(|rest| rest.strip_suffix(".fly"));
            if generation.is_some_and(|value| {
                value.len() == 16
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            }) && journal_header(&file.path(), candidate, network)?
            {
                has_journal = true;
                break;
            }
        }
        if !has_journal {
            return Ok(None);
        }
        found = Some(candidate.to_owned());
    }
    Ok(found)
}

fn guard_present(root: &Path, instance: &str) -> io::Result<bool> {
    if !directory(root)? {
        return Ok(false);
    }
    guard_directory_present(&root.join(instance))
}

fn guard_directory_present(dir: &Path) -> io::Result<bool> {
    if !directory(dir)? {
        return Ok(false);
    }
    let key = dir.join("guard.key");
    let Some(meta) = metadata(&key)? else {
        return Ok(false);
    };
    if !meta.is_file() || link(&meta) || meta.len() < 8 {
        return Ok(false);
    }
    let mut magic = [0; 8];
    File::open(key)?.read_exact(&mut magic)?;
    Ok(magic == *b"FLYGKW01")
}

impl ProfileSearch {
    pub(crate) fn is_collection_anchor(profile: &Path) -> bool {
        Locations::from_environment(std::env::consts::OS)
            .is_ok_and(|locations| locations.is_collection_anchor(profile)
                || profile.canonicalize().is_ok_and(|path| locations.is_collection_anchor(&path)))
    }

    // Installed launches alone use this choice. Never use a path from
    // preferences, nor allow a missing managed profile to select a neighbour.
    pub(crate) fn remembered(os: &str) -> io::Result<Option<CollectedProfile>> {
        Self::read_choice(Locations::from_environment(os)?)
    }

    fn read_choice(locations: Locations) -> io::Result<Option<CollectedProfile>> {
        if !directory(&locations.data.new)? { return Ok(None); }
        let file = locations.data.new.join("selected-profile");
        let Some(meta) = metadata(&file)? else { return Ok(None) };
        if link(&meta) || !meta.is_file() || meta.len() > 32
            || ownership(&locations.data_owner)? != Ownership::Ours {
            return Err(invalid_path());
        }
        let mut token = String::new();
        File::open(file)?.take(33).read_to_string(&mut token)?;
        if token == "default" { return Ok(None); }
        if !id(&token) || !directory(&locations.managed())? { return Err(invalid_path()); }
        let data = locations.managed().join(&token);
        if !directory(&data)? { return Err(invalid_path()); }
        let candidate = Self::candidate(&locations, data, true, true)?.ok_or_else(invalid_path)?;
        let search = Self { locations, portable_data: None, candidates: vec![candidate] };
        search.select(0).map(Some)
    }

    pub(crate) fn remember(&self, profile: &Path) -> io::Result<()> {
        Self::write_choice(&self.locations, profile)
    }

    pub(crate) fn reset_choice(os: &str) -> io::Result<()> {
        let l = Locations::from_environment(os)?;
        Self::write_choice(&l, &l.data.new.join("profile"))
    }

    fn write_choice(l: &Locations, profile: &Path) -> io::Result<()> {
        use std::io::Write;
        let data = profile.parent().ok_or_else(invalid_path)?;
        if profile != data.join("profile") || ownership(&l.data_owner)? != Ownership::Ours
            || !directory(&l.data.new)? {
            return Err(invalid_path());
        }
        let token = if data == l.data.new {
            "default"
        } else {
            if data.parent() != Some(l.managed().as_path()) { return Err(invalid_path()); }
            data.file_name().and_then(|name| name.to_str()).filter(|s| id(s)).ok_or_else(invalid_path)?
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&l.data.new)?;
        tmp.write_all(token.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(l.data.new.join("selected-profile")).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&l.data.new)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn discover(os: &str, portable_data: Option<&Path>) -> io::Result<Self> {
        Self::scan(Locations::from_environment(os)?, portable_data)
    }

    fn scan(locations: Locations, portable_data: Option<&Path>) -> io::Result<Self> {
        let data_owned = ownership(&locations.data_owner)? == Ownership::Ours;
        let actual_owner = locations.data_owner.canonicalize().ok();
        let guard_owned = ownership(&locations.guard_owner)? == Ownership::Ours;
        let mut roots = vec![(locations.data.old.clone(), false)];
        if data_owned && directory(&locations.data.new)? {
            roots.push((locations.data.new.clone(), true));
            let managed = locations.managed();
            if directory(&managed)? {
                for entry in fs::read_dir(managed)?.take(MAX_COLLECTION_ENTRIES) {
                    let entry = entry?;
                    if entry.file_name().to_str().is_some_and(id) && directory(&entry.path())? {
                        roots.push((entry.path(), true));
                    }
                }
            }
        }
        // The current directory may also be the installed data root.
        // Classify managed paths before deduplicating portable siblings.
        if let Some(portable) = portable_data.filter(|path| {
            path.is_absolute() && path.file_name().is_some_and(|name| name == "data")
        }) {
            roots.push((portable.to_path_buf(), false));
        }
        let mut seen = Vec::new();
        let mut candidates: Vec<ProfileCandidate> = Vec::new();
        for (data, collected) in roots {
            if !directory(&data).unwrap_or(false) {
                continue;
            }
            let actual = data.canonicalize()?;
            if seen.contains(&actual) {
                continue;
            }
            // Never enter managed data under an unmarked product directory.
            if !data_owned
                && (actual.starts_with(&locations.data_owner)
                    || actual_owner
                        .as_ref()
                        .is_some_and(|owner| actual.starts_with(owner)))
            {
                continue;
            }
            seen.push(actual);
            if let Some(candidate) = Self::candidate(&locations, data, collected, guard_owned)? {
                candidates.push(candidate);
            }
        }
        let counts = candidates
            .iter()
            .fold(std::collections::BTreeMap::new(), |mut map, entry| {
                if let Some(id) = &entry.instance {
                    let count = map.entry(id.clone()).or_insert(0usize);
                    *count = count.saturating_add(1);
                }
                map
            });
        for entry in &mut candidates {
            if entry.status == ProfileStatus::Ready
                && entry
                    .instance
                    .as_ref()
                    .and_then(|id| counts.get(id))
                    .is_some_and(|count| *count > 1)
            {
                entry.status = ProfileStatus::Ambiguous;
            }
        }
        Ok(Self {
            locations,
            portable_data: portable_data.map(Path::to_path_buf),
            candidates,
        })
    }

    fn candidate(
        locations: &Locations,
        data: PathBuf,
        collected: bool,
        guard_owned: bool,
    ) -> io::Result<Option<ProfileCandidate>> {
        let profile = data.join("profile");
        if !directory(&profile).unwrap_or(false) {
            return Ok(None);
        }
        let Some(network) = vault_network(&profile)? else {
            return Ok(None);
        };
        let instance = journal_instance(&profile, &network)?;
        let status = match instance.as_deref() {
            Some(id) => {
                let old = guard_present(&locations.guard.old, id)?;
                let new = guard_owned && guard_present(&locations.guard.new, id)?;
                match (old, new) {
                    (false, false) => ProfileStatus::GuardMissing,
                    (true, true) => ProfileStatus::Ambiguous,
                    (true, false) if collected && data != locations.data.new => {
                        ProfileStatus::GuardMissing
                    }
                    _ if ownership(&locations.data_owner)? == Ownership::Foreign
                        || ownership(&locations.guard_owner)? == Ownership::Foreign =>
                    {
                        ProfileStatus::Unavailable
                    }
                    _ if collected => ProfileStatus::Collected,
                    _ => ProfileStatus::Ready,
                }
            }
            None => ProfileStatus::Ambiguous,
        };
        let resolved = data.canonicalize()?;
        Ok(Some(ProfileCandidate {
            data,
            network: Some(network),
            status,
            instance,
            resolved,
        }))
    }

    pub(crate) fn select(&self, index: usize) -> io::Result<CollectedProfile> {
        let candidate = self
            .candidates
            .get(index)
            .filter(|item| item.status == ProfileStatus::Collected)
            .ok_or_else(invalid_path)?;
        let locations = &self.locations;
        if ownership(&locations.data_owner)? != Ownership::Ours
            || ownership(&locations.guard_owner)? != Ownership::Ours
            || !directory(&candidate.data)?
            || candidate.data.canonicalize()? != candidate.resolved
        {
            return Err(invalid_path());
        }
        let profile = candidate.data.join("profile");
        let network = candidate.network.as_deref().ok_or_else(invalid_path)?;
        let instance = candidate.instance.as_deref().ok_or_else(invalid_path)?;
        if !directory(&profile)?
            || vault_network(&profile)?.as_deref() != Some(network)
            || journal_instance(&profile, network)?.as_deref() != Some(instance)
        {
            return Err(invalid_path());
        }
        let guard = selected_guard(locations)?;
        if candidate.data != locations.data.new {
            let managed = locations.managed();
            if !directory(&managed)?
                || candidate.data.parent() != Some(managed.as_path())
                || candidate
                    .data
                    .file_name()
                    .is_none_or(|name| name != instance)
                || !guard_present(&locations.guard.new, instance)?
                || guard_present(&locations.guard.old, instance)?
            {
                return Err(invalid_path());
            }
        } else if !guard_directory_present(&guard.instance(instance)?)? {
            // Resolve the exact previous or current root as the host will.
            return Err(invalid_path());
        }
        Ok(CollectedProfile { profile, guard })
    }

    pub(crate) fn collect(&self, index: usize) -> io::Result<CollectedProfile> {
        self.collect_with(index, legacy_host_running, || Ok(()))
    }

    fn collect_with(
        &self,
        index: usize,
        other_host: impl FnOnce() -> io::Result<bool>,
        after_guard: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<CollectedProfile> {
        let candidate = self
            .candidates
            .get(index)
            .filter(|item| item.status == ProfileStatus::Ready)
            .ok_or_else(invalid_path)?;
        let id = candidate.instance.as_deref().ok_or_else(invalid_path)?;
        let l = &self.locations;
        let guard_parent = l.guard_owner.parent().ok_or_else(invalid_path)?;
        fs::create_dir_all(guard_parent)?;
        let _move = lock(&guard_parent.join("grinsight-layout.lock"))?;
        if !directory(&candidate.data)? || candidate.data.canonicalize()? != candidate.resolved {
            return Err(invalid_path());
        }
        let mut journal_locks = Vec::new();
        protect_profile(&candidate.data.join("profile"), &mut journal_locks)?;
        let current = Self::scan(l.clone(), self.portable_data.as_deref())?;
        if !current.candidates.contains(candidate)
            || candidate.data.starts_with(&l.data.new)
            || l.data.new.starts_with(&candidate.data)
        {
            return Err(invalid_path());
        }
        let managed = l.managed();
        let dest = managed.join(id);
        if directory(&l.data.new)? && directory(&managed)? && metadata(&dest)?.is_some() {
            return Err(occupied_path());
        }
        if other_host()? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another wallet is running",
            ));
        }
        fs::create_dir_all(l.data_owner.parent().ok_or_else(invalid_path)?)?;
        claim(&l.data_owner)?;
        claim(&l.guard_owner)?;
        for dir in [&l.data.new, &l.guard.new, &managed] {
            if !directory(dir)? {
                fs::create_dir(dir)?;
            }
        }
        if metadata(&dest)?.is_some() {
            return Err(occupied_path());
        }
        let old = l.guard.old.join(id);
        let new = l.guard.new.join(id);
        if guard_present(&l.guard.old, id)? {
            // Check the actual filesystem move before relocating the guard.
            // A portable profile could be on a different volume.
            let source_path = candidate.data.parent().ok_or_else(invalid_path)?;
            let source = tempfile::tempdir_in(source_path)?;
            let destination = tempfile::tempdir_in(&managed)?;
            rename_absent(source.path(), &destination.path().join("probe"))?;
            rename_absent(&old, &new)?;
            after_guard()?;
        }
        #[cfg(windows)]
        journal_locks.clear();
        rename_absent(&candidate.data, &dest)?;
        Ok(CollectedProfile {
            profile: dest.join("profile"),
            guard: selected_guard(l)?,
        })
    }
}

fn selected_guard(locations: &Locations) -> io::Result<GuardRoots> {
    Ok(GuardRoots {
        primary: locations.guard.new.clone(),
        previous: directory(&locations.guard.old)?.then(|| locations.guard.old.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLED: &str = "00112233445566778899aabbccddeeff";
    const PORTABLE: &str = "ffeeddccbbaa99887766554433221100";
    const INSTALLED_BYTES: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];
    const PORTABLE_BYTES: [u8; 16] = [
        0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        0x00,
    ];

    fn profile(data: &Path, id: &str, bytes: &[u8; 16]) -> io::Result<()> {
        let profile = data.join("profile");
        let journal = profile.join(format!("wallet-{id}"));
        fs::create_dir_all(&journal)?;
        let metadata = serde_json::json!({
            "format": "grinsight-fly-profile", "version": 1, "network": "test", "kdf": "scrypt",
            "log_n": 17, "r": 8, "p": 1, "salt": "00".repeat(32), "nonce": "00".repeat(24),
            "sealed": "ff".repeat(141)
        });
        fs::write(profile.join("profile.json"), metadata.to_string())?;
        let mut prefix = b"FLYJRNL1\x01\x00\x02\x00".to_vec();
        prefix.extend_from_slice(&[0u8; 32]);
        prefix.extend_from_slice(bytes);
        prefix.resize(176, 0);
        fs::write(journal.join("journal-0000000000000000.fly"), prefix)?;
        fs::write(data.join("ui.txt"), b"saved preferences")
    }

    fn guard(root: &Path, id: &str) -> io::Result<PathBuf> {
        let item = root.join(id);
        fs::create_dir_all(&item)?;
        fs::write(item.join("guard.key"), b"FLYGKW01synthetic")?;
        Ok(item)
    }

    #[test]
    fn only_the_first_wallet_of_a_collected_directory_is_reserved() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        let root = l.managed().join(PORTABLE);
        let anchor = root.join("profile");
        // Recreating wallet 1 with a new journal id would break selection too.
        assert!(l.is_collection_anchor(&anchor));
        profile(&root, PORTABLE, &PORTABLE_BYTES)?;
        assert!(l.is_collection_anchor(&anchor));
        assert!(!l.is_collection_anchor(&root.join("profile-2")));
        assert!(!l.is_collection_anchor(&l.data.new.join("profile")));
        assert!(!l.is_collection_anchor(&l.managed().join("misc/profile")));
        assert!(!l.is_collection_anchor(&tmp.path().join("portable/profiles").join(PORTABLE).join("profile")));
        Ok(())
    }

    #[test]
    fn a_scan_refuses_an_unrecognized_profile_without_destination_writes() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        profile(&l.data.old, INSTALLED, &INSTALLED_BYTES)?;
        guard(&l.guard.old, INSTALLED)?;
        fs::create_dir(&l.data_owner)?;
        fs::write(l.data_owner.join("legacy.note"), b"foreign folder")?;
        let flutter = tmp.path().join("other/data/profile");
        fs::create_dir_all(&flutter)?;
        fs::write(
            flutter.join("profile.json"),
            b"{\"format\":\"legacy-flutter\"}",
        )?;
        let portable = flutter.parent().ok_or_else(invalid_path)?;
        let search = ProfileSearch::scan(l.clone(), Some(portable))?;
        assert_eq!(search.candidates.len(), 1);
        assert_eq!(
            search.candidates.first().map(|item| item.status),
            Some(ProfileStatus::Unavailable)
        );
        assert_eq!(fs::read_dir(l.data_owner)?.count(), 1);
        assert!(!tmp.path().join("grinsight-layout.lock").exists());
        Ok(())
    }

    #[test]
    fn collects_whole_profiles_one_at_a_time_and_resumes_after_the_guard_move() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        let portable = tmp.path().join("portable/data");
        profile(&l.data.old, INSTALLED, &INSTALLED_BYTES)?;
        profile(&portable, PORTABLE, &PORTABLE_BYTES)?;
        let old_installed_guard = guard(&l.guard.old, INSTALLED)?;
        let old_portable_guard = guard(&l.guard.old, PORTABLE)?;
        let search = ProfileSearch::scan(l.clone(), Some(&portable))?;
        let chosen = search
            .candidates
            .iter()
            .position(|item| item.data == portable)
            .ok_or_else(invalid_path)?;
        let interrupted = search.collect_with(
            chosen,
            || Ok(false),
            || Err(io::ErrorKind::Interrupted.into()),
        );
        assert_eq!(
            interrupted.err().map(|err| err.kind()),
            Some(io::ErrorKind::Interrupted)
        );
        assert!(portable.join("profile/profile.json").is_file());
        assert!(!old_portable_guard.exists());
        assert!(l.guard.new.join(PORTABLE).join("guard.key").is_file());
        assert!(old_installed_guard.exists());

        let resumed = ProfileSearch::scan(l.clone(), Some(&portable))?;
        let chosen = resumed
            .candidates
            .iter()
            .position(|item| item.data == portable)
            .ok_or_else(invalid_path)?;
        let result = resumed.collect_with(chosen, || Ok(false), || Ok(()))?;
        assert_eq!(result.profile, l.managed().join(PORTABLE).join("profile"));
        assert_eq!(result.guard.primary, l.guard.new);
        assert_eq!(
            fs::read(l.managed().join(PORTABLE).join("ui.txt"))?,
            b"saved preferences"
        );
        assert!(!portable.exists());
        assert!(l.data.old.join("profile/profile.json").is_file());
        assert!(old_installed_guard.join("guard.key").is_file());
        let reopened = ProfileSearch::scan(l.clone(), Some(&portable))?;
        let picked = reopened
            .candidates
            .iter()
            .position(|item| item.status == ProfileStatus::Collected)
            .ok_or_else(invalid_path)?;
        assert_eq!(reopened.select(picked)?.profile, result.profile);
        reopened.remember(&result.profile)?;
        assert_eq!(ProfileSearch::read_choice(l.clone())?.ok_or_else(invalid_path)?.profile, result.profile);
        let marker = l.data.new.join("selected-profile");
        assert_eq!(fs::read_to_string(&marker)?, PORTABLE);
        assert!(reopened.remember(&portable.join("profile")).is_err());
        for invalid in ["", "../other", "C:/other/profile", INSTALLED] {
            fs::write(&marker, invalid)?;
            assert!(ProfileSearch::read_choice(l.clone()).is_err());
        }
        reopened.remember(&result.profile)?;
        fs::rename(l.guard.new.join(PORTABLE), l.guard.new.join("unavailable"))?;
        assert!(ProfileSearch::read_choice(l.clone()).is_err());
        ProfileSearch::write_choice(&l, &l.data.new.join("profile"))?;
        assert!(ProfileSearch::read_choice(l)?.is_none());
        Ok(())
    }

    #[test]
    fn current_installed_directory_is_not_a_portable_move_candidate() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        claim(&l.data_owner)?;
        profile(&l.data.new, INSTALLED, &INSTALLED_BYTES)?;
        guard(&l.guard.new, INSTALLED)?;
        let search = ProfileSearch::scan(l.clone(), Some(&l.data.new))?;
        assert_eq!(search.candidates.len(), 1);
        let selected = search.select(0)?;
        search.remember(&selected.profile)?;
        assert!(ProfileSearch::read_choice(l)?.is_none());
        Ok(())
    }

    #[test]
    fn occupied_slot_and_active_journal_never_move_the_guard() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        profile(&l.data.old, INSTALLED, &INSTALLED_BYTES)?;
        let original_guard = guard(&l.guard.old, INSTALLED)?;
        let active = lock(
            &l.data
                .old
                .join("profile")
                .join(format!("wallet-{INSTALLED}/lock")),
        )?;
        let busy = ProfileSearch::scan(l.clone(), None)?;
        let refused = busy
            .collect_with(0, || Ok(false), || Ok(()))
            .err()
            .map(|err| err.kind());
        assert_eq!(refused, Some(io::ErrorKind::WouldBlock));
        assert!(original_guard.join("guard.key").is_file());
        drop(active);

        claim(&l.data_owner)?;
        fs::create_dir_all(l.managed().join(INSTALLED))?;
        let existing = ProfileSearch::scan(l.clone(), None)?;
        let refused = existing
            .collect_with(0, || Ok(false), || Ok(()))
            .err()
            .map(|err| err.kind());
        assert_eq!(refused, Some(io::ErrorKind::AlreadyExists));
        assert_eq!(fs::read_dir(l.managed().join(INSTALLED))?.count(), 0);
        assert!(original_guard.join("guard.key").is_file());
        assert!(l.data.old.join("profile/profile.json").is_file());
        Ok(())
    }

    #[test]
    fn two_folders_naming_the_same_wallet_are_not_offered_for_collection() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        let portable = tmp.path().join("portable/data");
        profile(&l.data.old, INSTALLED, &INSTALLED_BYTES)?;
        profile(&portable, INSTALLED, &INSTALLED_BYTES)?;
        let original = guard(&l.guard.old, INSTALLED)?;
        let search = ProfileSearch::scan(l.clone(), Some(&portable))?;
        assert_eq!(search.candidates.len(), 2);
        assert!(search
            .candidates
            .iter()
            .all(|item| item.status == ProfileStatus::Ambiguous));
        assert!(search.collect_with(0, || Ok(false), || Ok(())).is_err());
        assert!(original.join("guard.key").is_file());
        assert!(!l.data_owner.exists());
        Ok(())
    }

    #[test]
    fn a_collected_profile_must_still_match_its_journal_and_guard_on_selection() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let l = Locations::windows(tmp.path());
        claim(&l.data_owner)?;
        profile(&l.data.new, INSTALLED, &INSTALLED_BYTES)?;
        let key = guard(&l.guard.old, INSTALLED)?.join("guard.key");
        let search = ProfileSearch::scan(l.clone(), None)?;
        assert_eq!(search.select(0)?.profile, l.data.new.join("profile"));
        fs::write(&key, b"unrecognizable guard")?;
        assert!(search.select(0).is_err());
        let fresh = ProfileSearch::scan(l, None)?;
        assert_eq!(
            fresh.candidates.first().map(|item| item.status),
            Some(ProfileStatus::GuardMissing)
        );
        Ok(())
    }
}
