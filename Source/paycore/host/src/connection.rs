//! Unified route and the local consent that allows clearnet connections.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "connection-route.json";
const VERSION: u8 = 1;
const LIMIT: u64 = 360_512;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Way {
    #[default]
    Pending,
    Tor,
    Obfs4,
    Snowflake,
    Own,
    Direct,
}

impl Way {
    pub(crate) const fn uses_tor(self) -> bool {
        matches!(self, Self::Tor | Self::Obfs4 | Self::Snowflake | Self::Own)
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Tor => "tor",
            Self::Obfs4 => "obfs4",
            Self::Snowflake => "snowflake",
            Self::Own => "own",
            Self::Direct => "direct",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Route {
    version: u8,
    pub(crate) way: Way,
    pub(crate) bridges: String,
    pub(crate) checked: Option<Checked>,
    direct_consent: Option<u64>,
    pub(crate) revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checked {
    pub(crate) at: u64,
    pub(crate) network: String,
    pub(crate) endpoints: [u8; 32],
}

impl Default for Route {
    fn default() -> Self {
        Self { version: VERSION, way: Way::Pending, bridges: String::new(), checked: None, direct_consent: None, revision: 0 }
    }
}

impl Route {
    pub(crate) fn pending(revision: u64) -> Self {
        Self { revision, ..Self::default() }
    }

    pub(crate) fn view(&self) -> Value {
        json!({
            "way": self.way.name(),
            "bridges": self.bridges,
            "checked": self.checked.as_ref().map(|check| check.at),
            "direct_consent": self.direct_consent,
            "revision": self.revision,
        })
    }

    pub(crate) fn direct(revision: u64, now: u64) -> Option<Self> {
        let route = Self { way: Way::Direct, direct_consent: Some(now), revision, ..Self::default() };
        route.valid().then_some(route)
    }

    pub(crate) fn tor(way: Way, bridges: String, revision: u64, checked: Option<Checked>) -> Option<Self> {
        if !way.uses_tor() { return None; }
        let route = Self { way, bridges, checked, revision, ..Self::default() };
        route.valid().then_some(route)
    }

    fn valid(&self) -> bool {
        if self.version != VERSION || self.bridges.len() > crate::tor_bridges::MAX_FILE
            || self.bridges.contains('\0')
            || self.checked.as_ref().is_some_and(|check| check.at == 0 || !matches!(check.network.as_str(), "main" | "test"))
        {
            return false;
        }
        match self.way {
            Way::Pending => self.bridges.is_empty() && self.checked.is_none() && self.direct_consent.is_none(),
            Way::Direct => self.bridges.is_empty() && self.checked.is_none() && self.direct_consent.is_some_and(|time| time > 0),
            Way::Tor => self.bridges.is_empty() && self.direct_consent.is_none(),
            Way::Obfs4 | Way::Snowflake | Way::Own => !self.bridges.trim().is_empty()
                && self.bridges != crate::tor_bridges::UNUSABLE && self.direct_consent.is_none(),
        }
    }
}

pub(crate) fn timestamp() -> Option<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|elapsed| elapsed.as_secs()).filter(|now| *now > 0)
}

pub(crate) fn path(profile: &Path) -> Option<PathBuf> {
    Some(profile.parent()?.join(FILE))
}

pub(crate) fn load(path: &Path) -> Route {
    fn read(path: &Path) -> Option<Route> {
        if !std::fs::symlink_metadata(path).ok()?.is_file() { return None; }
        let mut data = Vec::new();
        std::fs::File::open(path).ok()?.take(LIMIT.saturating_add(1)).read_to_end(&mut data).ok()?;
        if u64::try_from(data.len()).ok()? > LIMIT { return None; }
        let route: Route = serde_json::from_slice(&data).ok()?;
        route.valid().then_some(route)
    }
    read(path).unwrap_or_default()
}

pub(crate) fn save(path: &Path, route: &Route) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no connection settings directory"))?;
    let file_name = path.file_name().ok_or_else(|| io::Error::other("no connection settings filename"))?;
    // Use the same absolute spelling for both sides of the rename, including Windows UNC paths.
    let dir = dir.canonicalize()?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut temp, route)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(file_name)).map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(&dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_is_the_default_and_direct_needs_versioned_dated_consent() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FILE);
        assert_eq!(load(&path).way, Way::Pending);
        std::fs::write(&path, r#"{"version":1,"way":"direct","bridges":"","checked":null,"direct_consent":null,"revision":17}"#)?;
        assert_eq!(load(&path).way, Way::Pending);
        let approved = Route::direct(1, 12345).ok_or_else(|| io::Error::other("expected route"))?;
        save(&path, &approved)?;
        assert_eq!(load(&path), approved);
        let check = Checked { at: 12346, network: "test".into(), endpoints: [1; 32] };
        let fallback = Route::tor(Way::Obfs4, "Bridge obfs4 test".into(), 2, Some(check))
            .ok_or_else(|| io::Error::other("expected route"))?;
        save(&path, &fallback)?;
        assert_eq!(load(&path), fallback);
        assert!(Route::tor(Way::Tor, "Bridge obfs4 test".into(), 2, None).is_none());
        assert!(Route::tor(Way::Snowflake, String::new(), 2, None).is_none());
        Ok(())
    }
}
