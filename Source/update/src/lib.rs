//! The bytes accepted by the release downloader and installer.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

#[cfg(feature = "fetch")]
pub mod fetch;

use ring::{digest, signature};
use std::{collections::BTreeSet, fmt, fs::File, io, path::Path};

pub const MANIFEST_FILENAME: &str = "SHA256SUMS.txt";
pub const SIGNATURE_FILENAME: &str = "SHA256SUMS.txt.sig";
pub const MAX_SUMS_BYTES: usize = 64 * 1024;
pub const MAX_SIGNATURE_BYTES: usize = 64;
pub const MAX_ASSET_BYTES: u64 = 300 * 1024 * 1024;

// The owner fills this in before building a release that can verify updates.
// See Documents/UPDATE-SIGNING.ru.md for extracting the 32-byte Ed25519 key.
const UPDATE_SIGNING_PUBLIC_KEY_HEX: Option<&str> =
    Some("a58e7e2953b6c71c0cfa27e82d0f6193c18b49efa78f8948ab13cba5cc3d0160");

fn bundled_key() -> Option<[u8; 32]> {
    let key = hex32(UPDATE_SIGNING_PUBLIC_KEY_HEX?)?;
    (key != [0; 32]).then_some(key)
}

pub fn public_key_configured() -> bool {
    bundled_key().is_some()
}

#[derive(Debug, Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub struct Version(u32, u32, u32, u8);

/// Official release numbers, with a single optional uppercase revision letter.
pub fn version(input: &str) -> Option<Version> {
    if input.is_empty() || input.len() > 32 || !input.is_ascii() {
        return None;
    }
    let (digits, suffix) = match input.as_bytes().last().copied()? {
        s @ b'A'..=b'Z' => (input.get(..input.len().checked_sub(1)?)?, s),
        _ => (input, 0),
    };
    let mut parts = digits.split('.');
    let part = |p: &str| {
        if p.is_empty()
            || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit())
        {
            None
        } else {
            p.parse::<u32>().ok()
        }
    };
    let result = Version(
        part(parts.next()?)?,
        part(parts.next()?)?,
        part(parts.next()?)?,
        suffix,
    );
    parts.next().is_none().then_some(result)
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Asset {
    WindowsSetup,
    WindowsPortable,
    AndroidArm64,
    LinuxTarGz,
    LinuxDeb,
    LinuxRpm,
    LinuxCompatTarGz,
    LinuxCompatDeb,
    LinuxCompatRpm,
    MacOsDmg,
}

impl Asset {
    pub fn kind(self) -> &'static str {
        match self {
            Self::WindowsSetup => "windows-setup",
            Self::WindowsPortable => "windows-portable",
            Self::AndroidArm64 => "android-arm64",
            Self::LinuxTarGz => "linux-tar-gz",
            Self::LinuxDeb => "linux-deb",
            Self::LinuxRpm => "linux-rpm",
            Self::LinuxCompatTarGz => "linux-compat-tar-gz",
            Self::LinuxCompatDeb => "linux-compat-deb",
            Self::LinuxCompatRpm => "linux-compat-rpm",
            Self::MacOsDmg => "macos-dmg",
        }
    }

    pub fn parse_kind(input: &str) -> Option<Self> {
        [
            Self::WindowsSetup,
            Self::WindowsPortable,
            Self::AndroidArm64,
            Self::LinuxTarGz,
            Self::LinuxDeb,
            Self::LinuxRpm,
            Self::LinuxCompatTarGz,
            Self::LinuxCompatDeb,
            Self::LinuxCompatRpm,
            Self::MacOsDmg,
        ]
        .into_iter()
        .find(|kind| kind.kind() == input)
    }

    pub fn filename(self, release: &str) -> Result<String, Error> {
        version(release).ok_or(Error::Version)?;
        let suffix = match self {
            Self::WindowsSetup => "windows-x64-setup.exe",
            Self::WindowsPortable => "windows-x64-portable.exe",
            Self::AndroidArm64 => "android-arm64.apk",
            Self::LinuxTarGz => "linux-x86_64.tar.gz",
            Self::LinuxDeb => "linux-amd64.deb",
            Self::LinuxRpm => "linux-x86_64.rpm",
            Self::LinuxCompatTarGz => "linux-compat-x86_64.tar.gz",
            Self::LinuxCompatDeb => "linux-compat-amd64.deb",
            Self::LinuxCompatRpm => "linux-compat-x86_64.rpm",
            Self::MacOsDmg => "macos-universal.dmg",
        };
        Ok(format!("GrinSight-{release}-{suffix}"))
    }

    /// Every name a release may carry this package under for this
    /// machine, the preferred one first. After 0.5.0 each processor of a Mac
    /// has a package under a name of its own, and not every release has the
    /// one for Intel; 0.5.0 is the last one built for both.
    pub fn filenames(self, release: &str) -> Result<Vec<String>, Error> {
        self.names(release, apple_silicon())
    }

    fn names(self, release: &str, apple_silicon: bool) -> Result<Vec<String>, Error> {
        let usual = self.filename(release)?;
        Ok(match self {
            Self::MacOsDmg if apple_silicon => vec![mac_arm64(release), usual],
            Self::MacOsDmg => vec![mac_x64(release), usual],
            _ => vec![usual],
        })
    }
}

fn mac_arm64(release: &str) -> String {
    format!("GrinSight-{release}-macos-arm64.dmg")
}

fn mac_x64(release: &str) -> String {
    format!("GrinSight-{release}-macos-x64.dmg")
}

fn apple_silicon() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

#[derive(Debug)]
pub enum Error {
    NoPublicKey,
    Version,
    NotNewer,
    Manifest,
    Signature,
    AssetMissing,
    /// The signed list is of another release, not of the one it stands in.
    OtherRelease,
    /// The release has the package, but not for this machine's
    /// processor (an Intel Mac and a release built for Apple silicon alone).
    OtherMachine,
    AssetSize,
    Hash,
    Read(io::Error),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoPublicKey => "no-public-key",
            Self::Version => "version",
            Self::NotNewer => "not-newer",
            Self::Manifest => "manifest",
            Self::Signature => "signature",
            Self::AssetMissing => "asset-missing",
            Self::OtherRelease => "other-release",
            Self::OtherMachine => "other-machine",
            Self::AssetSize => "asset-size",
            Self::Hash => "hash",
            Self::Read(_) => "read",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(e) => Some(e),
            _ => None,
        }
    }
}

/// A release asset named by a signed manifest for an eligible release.
/// Read the exact executable or package that the installer will use.
#[derive(Debug, Clone)]
pub struct VerifiedAsset {
    filename: String,
    sha256: [u8; 32],
}

impl VerifiedAsset {
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// What a retained part of a download belongs to.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    pub fn verify_reader(&self, mut source: impl io::Read) -> Result<(), Error> {
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut buf = vec![0; 64 * 1024];
        let mut size = 0u64;
        loop {
            let bytes = match source.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => buf.get(..count).ok_or(Error::AssetSize)?,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Error::Read(error)),
            };
            size = size.saturating_add(u64::try_from(bytes.len()).map_err(|_| Error::AssetSize)?);
            if size > MAX_ASSET_BYTES {
                return Err(Error::AssetSize);
            }
            hash.update(bytes);
        }
        if size == 0 {
            return Err(Error::AssetSize);
        }
        if hash.finish().as_ref() != self.sha256 {
            return Err(Error::Hash);
        }
        Ok(())
    }

    pub fn verify_file(&self, file: &Path) -> Result<(), Error> {
        self.verify_reader(File::open(file).map_err(Error::Read)?)
    }
}

fn hex32(raw: &str) -> Option<[u8; 32]> {
    fn nibble(digit: u8) -> Option<u8> {
        match digit {
            b'0'..=b'9' => digit.checked_sub(b'0'),
            b'a'..=b'f' => digit.checked_sub(b'a')?.checked_add(10),
            b'A'..=b'F' => digit.checked_sub(b'A')?.checked_add(10),
            _ => None,
        }
    }
    if raw.len() != 64 {
        return None;
    }
    let mut hash = [0u8; 32];
    let (digits, _) = raw.as_bytes().as_chunks::<2>();
    for (byte, &[hi, lo]) in hash.iter_mut().zip(digits) {
        *byte = (nibble(hi)? << 4) | nibble(lo)?;
    }
    Some(hash)
}

fn manifest_digest(manifest: &[u8], filename: &str) -> Result<Option<[u8; 32]>, Error> {
    let manifest = std::str::from_utf8(manifest).map_err(|_| Error::Manifest)?;
    let mut names = BTreeSet::new();
    let mut matching = None;
    for line in manifest.lines() {
        let (sum, tail) = line.split_at_checked(64).ok_or(Error::Manifest)?;
        let digest = hex32(sum).ok_or(Error::Manifest)?;
        let name = tail
            .strip_prefix("  ")
            .or_else(|| tail.strip_prefix(" *"))
            .ok_or(Error::Manifest)?;
        if name.is_empty()
            || name.len() > 160
            || name.starts_with('.')
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || !names.insert(name.to_ascii_lowercase())
        {
            return Err(Error::Manifest);
        }
        if name == filename {
            matching = Some(digest);
        }
    }
    Ok(matching)
}

/// The trust anchor is compiled into the program. A release cannot supply its
/// own key or change the format of the signed manifest.
pub fn verify_release(
    current: &str,
    latest: &str,
    asset: Asset,
    manifest: &[u8],
    signed: &[u8],
) -> Result<VerifiedAsset, Error> {
    let key = bundled_key().ok_or(Error::NoPublicKey)?;
    verify_with_key(current, latest, asset, manifest, signed, &key)
}

fn verify_with_key(
    current: &str,
    latest: &str,
    asset: Asset,
    manifest: &[u8],
    signed: &[u8],
    key: &[u8; 32],
) -> Result<VerifiedAsset, Error> {
    verify_for(current, latest, asset, manifest, signed, key, apple_silicon())
}

fn verify_for(
    current: &str,
    latest: &str,
    asset: Asset,
    manifest: &[u8],
    signed: &[u8],
    key: &[u8; 32],
    apple_silicon: bool,
) -> Result<VerifiedAsset, Error> {
    let installed = version(current).ok_or(Error::Version)?;
    let candidate = version(latest).ok_or(Error::Version)?;
    if candidate <= installed {
        return Err(Error::NotNewer);
    }
    if manifest.is_empty() || manifest.len() > MAX_SUMS_BYTES {
        return Err(Error::Manifest);
    }
    if signed.len() != MAX_SIGNATURE_BYTES {
        return Err(Error::Signature);
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, signed)
        .map_err(|_| Error::Signature)?;

    let mut found = None;
    for filename in asset.names(latest, apple_silicon)? {
        if let Some(hash) = manifest_digest(manifest, &filename)? {
            found = Some((filename, hash));
            break;
        }
    }
    let Some((filename, hash)) = found else {
        // the package is there, but for the other processor: said as it is
        if asset == Asset::MacOsDmg && manifest_digest(manifest, &mac_arm64(latest))?.is_some() {
            return Err(Error::OtherMachine);
        }
        // An old signed list put beside new files says nothing about them
        let own = format!("GrinSight-{latest}-");
        let named = manifest.split(|b| *b == b'\n').any(|line| line.get(66..).is_some_and(|name| name.starts_with(own.as_bytes())));
        return Err(if named { Error::AssetMissing } else { Error::OtherRelease });
    };
    Ok(VerifiedAsset {
        filename,
        sha256: hash,
    })
}

// The test key below must never reach a program that people run: a release
// build with `testkit` switched on is refused at compile time.
#[cfg(all(feature = "testkit", not(test), not(debug_assertions)))]
compile_error!("fly-update: the `testkit` feature (test signing key) is not allowed in a release build");

#[cfg(any(test, feature = "testkit"))]
pub mod testkit {
    //! Published test vector for local fixtures, independent of the release key.
    use super::*;
    use ring::signature::KeyPair;

    // Public test vector from RFC 8032 §7.1. Never a release key.
    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const PUBLIC: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

    pub(super) fn public_key() -> io::Result<[u8; 32]> {
        hex32(PUBLIC).ok_or_else(|| io::Error::other("bad ed25519 test public key"))
    }

    pub fn sign_manifest(manifest: &[u8]) -> io::Result<signature::Signature> {
        let seed = hex32(SEED).ok_or_else(|| io::Error::other("bad ed25519 test seed"))?;
        let key = signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| io::Error::other("bad ed25519 test key"))?;
        assert_eq!(key.public_key().as_ref(), public_key()?);
        Ok(key.sign(manifest))
    }

    /// `verify_release` with the published test key in place of the real one.
    pub fn verify_test_release(
        current: &str, latest: &str, asset: Asset, manifest: &[u8], signed: &[u8],
    ) -> Result<VerifiedAsset, Error> {
        verify_with_key(current, latest, asset, manifest, signed, &public_key().map_err(Error::Read)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use testkit::{public_key, sign_manifest as sign};

    const PAYLOAD: &[u8] = b"offline update test payload";
    const LATEST: &str = "0.4.8";
    const ASSET: Asset = Asset::WindowsPortable;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn manifest(release: &str, asset: Asset) -> Result<String, Error> {
        let filename = asset.filename(release)?;
        let hash: String = digest::digest(&digest::SHA256, PAYLOAD)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(format!("{hash}  {filename}\r\n"))
    }

    #[test]
    fn an_update_requires_a_valid_signature_before_installation() -> TestResult {
        let sums = manifest(LATEST, ASSET)?;
        let bytes = sums.as_bytes();
        let signed = sign(bytes)?;
        let key = public_key()?;
        let verified = verify_with_key("0.4.7A", LATEST, ASSET, bytes, signed.as_ref(), &key)?;
        assert_eq!(
            verified.filename(),
            "GrinSight-0.4.8-windows-x64-portable.exe"
        );
        assert!(verified.verify_reader(PAYLOAD).is_ok());
        assert!(matches!(
            verified.verify_reader(&b"changed"[..]),
            Err(Error::Hash)
        ));
        assert!(matches!(
            verified.verify_reader(&b""[..]),
            Err(Error::AssetSize)
        ));
        assert!(matches!(
            verified.verify_reader(io::repeat(0).take(MAX_ASSET_BYTES.saturating_add(1))),
            Err(Error::AssetSize)
        ));
        let tampered = sums.replace("\r\n", "\n");
        assert!(matches!(
            verify_with_key(
                "0.4.7A",
                LATEST,
                ASSET,
                tampered.as_bytes(),
                signed.as_ref(),
                &key
            ),
            Err(Error::Signature)
        ));
        assert!(matches!(
            verify_with_key(
                "0.4.7A",
                LATEST,
                ASSET,
                bytes,
                &[0; MAX_SIGNATURE_BYTES],
                &key
            ),
            Err(Error::Signature)
        ));
        assert!(matches!(
            verify_with_key("0.4.7A", LATEST, ASSET, bytes, &[], &key),
            Err(Error::Signature)
        ));
        Ok(())
    }

    #[test]
    fn a_signed_older_or_equal_release_is_refused() -> TestResult {
        let key = public_key()?;
        for (current, latest) in [
            ("0.4.8", "0.4.7A"),
            ("0.4.7B", "0.4.7A"),
            ("0.4.8", "0.4.8"),
        ] {
            let sums = manifest(latest, ASSET)?;
            let signed = sign(sums.as_bytes())?;
            assert!(matches!(
                verify_with_key(
                    current,
                    latest,
                    ASSET,
                    sums.as_bytes(),
                    signed.as_ref(),
                    &key
                ),
                Err(Error::NotNewer)
            ));
        }
        assert!(version("0.4.7") < version("0.4.7A"));
        assert!(version("0.4.7A") < version("0.4.8"));
        assert!(version("0.4.9Z") < version("0.4.10"));
        for bad in [
            "0.04.8",
            "0.4.8a",
            "../0.4.8",
            "0.4.8A/",
            "0.4.8\0",
            "0.4.8AA",
            "4294967296.0.0",
        ] {
            assert_eq!(version(bad), None, "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn an_unlisted_asset_is_refused_even_if_the_manifest_signature_is_valid() -> TestResult {
        let sums = manifest(LATEST, Asset::WindowsSetup)?;
        let signed = sign(sums.as_bytes())?;
        let key = public_key()?;
        assert!(matches!(
            verify_with_key(
                "0.4.7A",
                LATEST,
                ASSET,
                sums.as_bytes(),
                signed.as_ref(),
                &key
            ),
            Err(Error::AssetMissing)
        ));
        Ok(())
    }

    /// 0.5.0. A Mac with Apple silicon takes the package built for it and
    /// falls back to the one built for both processors; a Mac with an Intel
    /// processor takes its own package or the one for both, and a release with
    /// neither is said to be for another machine, not to lack the package.
    #[test]
    fn linux_editions_cannot_substitute_for_each_other() -> TestResult {
        let key = public_key()?;
        for (regular, compat, suffix) in [
            (Asset::LinuxDeb, Asset::LinuxCompatDeb, "amd64.deb"),
            (Asset::LinuxRpm, Asset::LinuxCompatRpm, "x86_64.rpm"),
            (Asset::LinuxTarGz, Asset::LinuxCompatTarGz, "x86_64.tar.gz"),
        ] {
            assert_eq!(compat.filename("0.5.6")?, format!("GrinSight-0.5.6-linux-compat-{suffix}"));
            for (wanted, other) in [(compat, regular), (regular, compat)] {
                assert_eq!(Asset::parse_kind(wanted.kind()), Some(wanted));
                let sums = manifest("0.5.6", wanted)?;
                let bytes = sums.as_bytes();
                let signature = sign(bytes)?;
                let verify = |kind| verify_with_key("0.5.5", "0.5.6", kind, bytes, signature.as_ref(), &key);
                assert_eq!(verify(wanted)?.filename(), wanted.filename("0.5.6")?);
                assert!(matches!(verify(other), Err(Error::AssetMissing)));
            }
        }
        Ok(())
    }

    #[test]
    fn the_mac_package_follows_the_processor() -> TestResult {
        let key = public_key()?;
        let both = manifest(LATEST, Asset::MacOsDmg)?;
        let universal = Asset::MacOsDmg.filename(LATEST)?;
        let arm = both.replace(&universal, &mac_arm64(LATEST));
        assert_ne!(arm, both);
        let named = |sums: &str, apple_silicon: bool| -> Result<Result<String, Error>, Box<dyn std::error::Error>> {
            let signed = sign(sums.as_bytes())?;
            Ok(verify_for("0.4.7A", LATEST, Asset::MacOsDmg, sums.as_bytes(), signed.as_ref(), &key, apple_silicon)
                .map(|verified| verified.filename().to_owned()))
        };
        // only the package for both processors: every Mac takes it
        assert_eq!(named(&both, true)?.ok(), Some(universal.clone()));
        assert_eq!(named(&both, false)?.ok(), Some(universal.clone()));
        // both packages: each Mac takes its own
        let two = format!("{both}{arm}");
        assert_eq!(named(&two, true)?.ok(), Some(mac_arm64(LATEST)));
        assert_eq!(named(&two, false)?.ok(), Some(universal.clone()));
        // only the package for Apple silicon
        assert_eq!(named(&arm, true)?.ok(), Some(mac_arm64(LATEST)));
        assert!(matches!(named(&arm, false)?, Err(Error::OtherMachine)));
        // a package for each processor: each Mac takes its own
        let intel = both.replace(&universal, &mac_x64(LATEST));
        let split = format!("{arm}{intel}");
        assert_eq!(named(&split, true)?.ok(), Some(mac_arm64(LATEST)));
        assert_eq!(named(&split, false)?.ok(), Some(mac_x64(LATEST)));
        // neither: the package is missing, whatever the processor
        let none = manifest(LATEST, Asset::WindowsSetup)?;
        assert!(matches!(named(&none, true)?, Err(Error::AssetMissing)));
        assert!(matches!(named(&none, false)?, Err(Error::AssetMissing)));
        // the names for cleaning up after a download follow the same order
        assert_eq!(Asset::MacOsDmg.names(LATEST, true)?, [mac_arm64(LATEST), universal.clone()]);
        assert_eq!(Asset::MacOsDmg.names(LATEST, false)?, [mac_x64(LATEST), universal]);
        assert_eq!(Asset::WindowsSetup.names(LATEST, true)?, [Asset::WindowsSetup.filename(LATEST)?]);
        // no other package is ever told "another machine"
        let signed = sign(arm.as_bytes())?;
        assert!(matches!(verify_for("0.4.7A", LATEST, Asset::LinuxDeb, arm.as_bytes(), signed.as_ref(), &key, false), Err(Error::AssetMissing)));
        Ok(())
    }

    #[test]
    fn manifest_filenames_are_exact_unambiguous_release_basenames() -> TestResult {
        let sums = manifest(LATEST, ASSET)?;
        let filename = ASSET.filename(LATEST)?;
        let key = public_key()?;
        for invalid in [
            format!("{sums}{sums}"),
            format!(
                "{sums}{}",
                sums.replace(&filename, &filename.to_ascii_lowercase())
            ),
            sums.replace(&filename, &format!("../{filename}")),
            sums.replace(&filename, &format!("other\\{filename}")),
            sums.replace(&filename, &format!("{filename} \r")),
        ] {
            let signed = sign(invalid.as_bytes())?;
            assert!(matches!(
                verify_with_key(
                    "0.4.7A",
                    LATEST,
                    ASSET,
                    invalid.as_bytes(),
                    signed.as_ref(),
                    &key
                ),
                Err(Error::Manifest)
            ));
        }
        let binary = sums.replace("  ", " *");
        let signed = sign(binary.as_bytes())?;
        assert!(verify_with_key(
            "0.4.7A",
            LATEST,
            ASSET,
            binary.as_bytes(),
            signed.as_ref(),
            &key
        )
        .is_ok());
        Ok(())
    }

    #[test]
    fn a_release_never_uses_the_public_test_key() -> TestResult {
        let sums = manifest(LATEST, ASSET)?;
        let signed = sign(sums.as_bytes())?;
        let attempted = verify_release("0.4.7A", LATEST, ASSET, sums.as_bytes(), signed.as_ref());
        assert!(matches!(
            attempted,
            Err(Error::NoPublicKey | Error::Signature)
        ));
        Ok(())
    }
}
