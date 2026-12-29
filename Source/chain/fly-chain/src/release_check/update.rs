//! Read-only verification used by the portable launcher and release tooling.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use fly_chain_headers::chain::redirected;
use fly_chain_tips::ask::release::assets::AssetError;
use fly_update::{
    self as signing, Asset, VerifiedAsset, MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES,
};
pub(super) use fly_update::{MANIFEST_FILENAME as SUMS, SIGNATURE_FILENAME as SIGNATURE};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::Path,
    process::ExitCode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Problem {
    Unavailable,
    /// The release has no signed list of its own, or not the files it names.
    Unsigned,
    Refused,
    Network,
    Redirect,
    Interrupted,
    Cancelled,
    Busy,
    Version,
    Signature,
    Asset,
    /// The package is available only for a different CPU architecture.
    OtherMachine,
    Size,
    Storage,
    Hash,
}

pub(super) type Result<T> = std::result::Result<T, Problem>;
impl Problem {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Unsigned => "unsigned",
            Self::Refused => "refused",
            Self::Network => "network",
            Self::Redirect => "redirect",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
            Self::Version => "version",
            Self::Signature => "signature",
            Self::Asset => "asset",
            Self::OtherMachine => "other-machine",
            Self::Size => "size",
            Self::Storage => "storage",
            Self::Hash => "hash",
        }
    }
}

impl From<AssetError> for Problem {
    fn from(err: AssetError) -> Self {
        match err {
            // asked for only after a signed list has named it
            AssetError::Missing => Self::Unsigned,
            AssetError::Network | AssetError::Response => Self::Network,
            AssetError::Redirect => Self::Redirect,
            AssetError::Size => Self::Size,
            AssetError::Interrupted => Self::Interrupted,
            AssetError::Cancelled => Self::Cancelled,
            AssetError::Storage => Self::Storage,
        }
    }
}

impl From<signing::Error> for Problem {
    fn from(err: signing::Error) -> Self {
        match err {
            signing::Error::NoPublicKey => Self::Unavailable,
            signing::Error::Version | signing::Error::NotNewer => Self::Version,
            signing::Error::Manifest | signing::Error::Signature => Self::Signature,
            signing::Error::AssetMissing => Self::Asset,
            signing::Error::OtherRelease => Self::Unsigned,
            signing::Error::OtherMachine => Self::OtherMachine,
            signing::Error::AssetSize => Self::Size,
            signing::Error::Hash => Self::Hash,
            signing::Error::Read(_) => Self::Storage,
        }
    }
}

pub(super) fn storage<T>(result: io::Result<T>) -> Result<T> {
    result.map_err(|_| Problem::Storage)
}

pub(super) fn regular(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !redirected(&meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(Problem::Storage),
    }
}

fn local_metadata(directory: &Path, filename: &str, limit: usize) -> Result<Vec<u8>> {
    let path = directory.join(filename);
    let max = u64::try_from(limit).map_err(|_| Problem::Size)?;
    let info = regular(&path)?.ok_or(Problem::Storage)?;
    if info.len() > max {
        return Err(Problem::Size);
    }
    let mut bytes = Vec::new();
    let file = storage(File::open(path))?;
    storage(file.take(max.saturating_add(1)).read_to_end(&mut bytes))?;
    if bytes.len() > limit {
        return Err(Problem::Size);
    }
    Ok(bytes)
}

/// Read-only release acceptance with the updater's trust anchor and checks.
pub(crate) fn verify_local(args: &[String]) -> ExitCode {
    if matches!(args, [_, flag] if flag == "--key-configured") {
        let configured = signing::public_key_configured();
        println!("UPDATE_PUBLIC_KEY_CONFIGURED={configured}");
        return if configured {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let [_, current, latest, kind, directory] = args else {
        eprintln!(
            "usage: verify-update INSTALLED_VERSION RELEASE_VERSION ASSET_KIND RELEASE_DIRECTORY"
        );
        return ExitCode::from(2);
    };
    let Some(asset) = Asset::parse_kind(kind) else {
        eprintln!("unknown update asset kind");
        return ExitCode::from(2);
    };
    let directory = Path::new(directory);
    let read = |filename, limit| {
        local_metadata(directory, filename, limit).inspect_err(|problem| {
            eprintln!(
                "update verification failed: {} ({filename})",
                problem.code()
            );
        })
    };
    let Ok(manifest) = read(SUMS, MAX_SUMS_BYTES) else {
        return ExitCode::FAILURE;
    };
    let Ok(signature) = read(SIGNATURE, MAX_SIGNATURE_BYTES) else {
        return ExitCode::FAILURE;
    };
    let result: Result<VerifiedAsset> = (|| {
        let verified = signing::verify_release(current, latest, asset, &manifest, &signature)?;
        let path = directory.join(verified.filename());
        let _ = regular(&path)?.ok_or(Problem::Storage)?;
        verified.verify_file(&path)?;
        Ok(verified)
    })();
    match result {
        Ok(verified) => {
            println!(
                "Update signature and SHA-256 verified: {}",
                verified.filename()
            );
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("update verification failed: {}", problem.code());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_bounded_and_must_be_a_regular_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join(SUMS), b"abc")?;
        assert!(matches!(
            local_metadata(dir.path(), SUMS, 2),
            Err(Problem::Size)
        ));
        assert!(matches!(local_metadata(dir.path(), SUMS, 3), Ok(b) if b == b"abc"));
        assert!(matches!(
            local_metadata(dir.path(), SIGNATURE, 3),
            Err(Problem::Storage)
        ));
        fs::create_dir(dir.path().join(SIGNATURE))?;
        assert!(matches!(
            local_metadata(dir.path(), SIGNATURE, 3),
            Err(Problem::Storage)
        ));
        Ok(())
    }
}
