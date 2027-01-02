//! Building the payment core of one profile. Everything here runs on the
//! thread that will own the core.
use crate::profile::{hex, Network, Secrets};
use crate::transport::{HostMailbox, Launcher, SharedReport};
use crate::{ChainPorts, HostFail, Setup};
use fly_paycore_bridge::ports::{JsonCodec, Ports};
use fly_paycore_bridge::runner::NostrFactory;
use fly_paycore_bridge::Bridge;
use fly_paycore_guard_os::{OpenError as GuardError, Origin, OsGuard};
use fly_paycore_store::{FsDir, Guard, GuardCheck, Identity, LockedDir, RootKey};
use fly_paycore_wallet::transfer::{Restored, WalletSnapshot};
use fly_paycore_wallet::Core;
use grin_core::core::hash::Hashed;
use grin_core::global::{self, ChainTypes};
use grin_keychain::{ExtKeychain, Keychain};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) mod creation;
mod neighbour_chain;
pub(crate) mod previous_chain;

/// The payment core as the host runs it.
pub type HostCore = Core<FsDir, OsGuard, ExtKeychain>;
/// The bridge as the host runs it.
pub type HostBridge = Bridge<FsDir, OsGuard, ExtKeychain>;

/// Where the files of a profile are.
#[derive(Clone)]
pub(crate) struct Places {
    /// The profile directory.
    pub profile: PathBuf,
    /// Root of the tail guards, outside the profile directory.
    pub guard_root: PathBuf,
    /// The older guard directory if it still holds any keys. Never created
    /// by fallback or used when a wallet has guards in both locations.
    pub previous_guard_root: Option<PathBuf>,
    /// The Nostr program and its current configuration, if available.
    pub nostr: Option<crate::Nostr>,
    /// The chain program and its settings, if the host has one.
    pub chain: Option<crate::chain::ChainProgram>,
    /// The Tor program for payments to and from the address, if the host
    /// has one.
    pub onion: Option<crate::onion::OnionProgram>,
    /// The key the device keeps for the tail guard, where whoever started
    /// the host has one (`--device-key-stdin`).
    pub device_key: Option<zeroize::Zeroizing<[u8; 32]>>,
    /// The owner's Tor switch, shared with what is started from here.
    pub tor: crate::chain::TorSwitch,
    /// The clocks of this device, for everything here that waits.
    pub clock: fly_paycore_clock::LocalClock,
}

/// What the tail guard's key is tied to: `os_user` - this user on this
/// machine (Windows); `device` - a key the device keeps, together with the
/// password; `password` - the password alone, so that a profile copied
/// with its guard directory is not noticed as moved.
pub(crate) fn guard_binding(places: &Places) -> &'static str {
    binding(cfg!(windows), DEVICE_KEY_REQUIRED, places.device_key.is_some())
}

/// A phone keeps a key for the guard. Without it the wallet does not open:
/// a guard tied to the password alone would come over with a copy of the
/// profile and say nothing (K140, ADR-074).
const DEVICE_KEY_REQUIRED: bool = cfg!(any(target_os = "android", target_os = "ios"));

fn binding(os_user: bool, required: bool, has_key: bool) -> &'static str {
    match (os_user, has_key, required) {
        (true, ..) => "os_user",
        (_, true, _) => "device",
        (_, false, true) => "unavailable",
        (_, false, false) => "password",
    }
}

fn storage_targets(
    places: &Places,
    instance: Option<&[u8; 16]>,
    require_vault: bool,
) -> Vec<(&'static str, Option<PathBuf>)> {
    let mut paths = vec![
        ("profile", Some(places.profile.clone())),
        ("guard_root", Some(shown_guard_root(places, instance))),
    ];
    if require_vault || crate::profile::exists(&places.profile) {
        paths.push(("vault", Some(places.profile.join(crate::profile::FILE))));
    }
    if let Some(instance) = instance {
        paths.push(("journal", Some(journal_dir(&places.profile, instance))));
        paths.push(("guard", guard_path(places, instance).ok()));
    }
    paths
}

pub(crate) fn profile_storage_shared(places: &Places, instance: Option<&[u8; 16]>) -> Option<bool> {
    let paths: Vec<_> = storage_targets(places, instance, false)
        .into_iter()
        .map(|(_, path)| path)
        .collect::<Option<_>>()?;
    let mut complete = true;
    for path in paths {
        match storage_shared(&path) {
            Ok(true) => return Some(true),
            Ok(false) => {}
            Err(_) => complete = false,
        }
    }
    complete.then_some(false)
}

/// An explicit access check only inspects the wallet paths already selected by
/// this host. The protection root can be shared between profiles and is never
/// modified by this command.
pub(crate) fn profile_storage_report(places: &Places, instance: Option<&[u8; 16]>) -> Value {
    let mut shared = false;
    let mut unknown = false;
    let findings: Vec<_> = storage_targets(places, instance, instance.is_some())
        .iter()
        .filter_map(|(kind, path)| {
            let status = match path.as_deref().map(storage_shared) {
                Some(Ok(true)) => {
                    shared = true;
                    "shared"
                }
                Some(Ok(false)) => return None,
                Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                    unknown = true;
                    "missing"
                }
                _ => {
                    unknown = true;
                    "unknown"
                }
            };
            Some(serde_json::json!({
                "kind": kind,
                "path": path.as_deref().map(Path::to_string_lossy),
                "status": status,
            }))
        })
        .collect();
    serde_json::json!({
        "shared": shared,
        "complete": !unknown && instance.is_some(),
        "locked": instance.is_none(),
        "findings": findings,
    })
}

#[cfg(windows)]
fn storage_shared(path: &Path) -> std::io::Result<bool> {
    fly_paycore_guard_os::storage_has_shared_grants(path)
}

#[cfg(all(unix, not(target_os = "android")))]
fn storage_shared(path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = std::fs::symlink_metadata(path)?;
    Ok(metadata.file_type().is_symlink() || metadata.permissions().mode() & 0o077 != 0)
}

#[cfg(all(not(windows), any(not(unix), target_os = "android")))]
fn storage_shared(_path: &Path) -> std::io::Result<bool> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Why a profile did not open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fail {
    /// The tail guard's key was made by another user or machine.
    GuardForeign,
    /// The tail guard's key file is not readable as one.
    GuardDamaged,
    /// The journal of this profile is not where it should be.
    NoJournal,
    /// A different copy already holds the legacy journal lock.
    BusyOtherCopy,
    /// The copy brought to a restore is of another wallet.
    OtherWallet,
    /// Anything else; the text names the step, never a secret.
    Other(String),
}

/// What opening found out.
pub(crate) struct Opened {
    pub(super) witnesses: crate::module_file::RouteWitnesses,
    pub guard: GuardCheck,
    pub nostr_settings_changed: bool,
    pub recovered: bool,
    pub guard_key: Origin,
    pub own_point: Option<std::sync::Arc<crate::own_point::OwnPoint>>,
}

fn other(step: &str) -> Fail {
    Fail::Other(step.to_string())
}

pub(super) fn guard_path(places: &Places, instance: &[u8; 16]) -> std::io::Result<PathBuf> {
    let roots = crate::app_layout::GuardRoots {
        primary: places.guard_root.clone(),
        previous: places.previous_guard_root.clone(),
    };
    roots.instance(&hex(instance))
}

pub(crate) fn shown_guard_root(places: &Places, instance: Option<&[u8; 16]>) -> PathBuf {
    instance.and_then(|instance| guard_path(places, instance).ok())
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| places.guard_root.clone())
}

/// Directory of the journal of the wallet instance.
pub(crate) fn journal_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("wallet-{}", hex(instance)))
}

pub(crate) fn chain_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("chain-{}", hex(instance)))
}

fn chain_backups(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("previous-chain-{}", hex(instance)))
}

/// Tor's files for payments to the address: of this wallet alone, so two
/// wallets on one computer do not touch each other's Tor.
fn onion_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("onion-{}", hex(instance)))
}

/// Remove everything this wallet keeps on the computer, including the
/// profile, journal, tail guard, chain files and both
/// Tors' files with their keys. Only directories named by the wallet's own
/// number are touched - nothing else in the profile's folder, and nothing
/// of another wallet. What is not there is passed over, so a removal cut
/// short can be done again. The profile's file goes last:
/// while it is there the removal can still be asked for and finished.
pub(crate) fn forget(
    places: &Places,
    instance: &[u8; 16],
    lease: &crate::profile::Lease,
) -> Result<(), HostFail> {
    let journal = journal_dir(&places.profile, instance);
    // An interrupted deletion can have removed the journal already.
    let _journal_lock = journal_lock(&journal)?;
    let guard = guard_path(places, instance).map_err(crate::profile_io)?;
    let mine = [
        places.profile.join(ui_directory(instance)),
        onion_dir(&places.profile, instance),
        transport_dir(&places.profile, instance),
        glaux_dir(&places.profile, instance),
        crate::board::directory(&places.profile, instance),
        crate::chat_requests::directory(&places.profile, instance),
        crate::senders::directory(&places.profile, instance),
        crate::till::directory(&places.profile, instance),
        crate::deals::directory(&places.profile, instance),
        crate::transfer::copies::directory(&places.profile, instance),
        exchange_dir(&places.profile, instance),
        chain_dir(&places.profile, instance),
        chain_backups(&places.profile, instance),
        previous_chain::exports(&places.profile, instance),
        guard,
    ];
    for dir in mine {
        remove_wallet_dir(&dir).map_err(crate::profile_io)?;
    }
    remove_wallet_dir(&journal).map_err(crate::profile_io)?;
    lease.remove()?;
    Ok(())
}

fn lock_journal(dir: FsDir) -> Result<LockedDir<FsDir>, Fail> {
    LockedDir::acquire(dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Fail::BusyOtherCopy
        } else {
            other("the wallet journal could not be locked")
        }
    })
}

fn journal_lock(path: &Path) -> Result<Option<LockedDir<FsDir>>, Fail> {
    match previous_chain::directory(path) {
        Ok(true) => lock_journal(FsDir::new(path).map_err(|_| other("the wallet directory could not be opened"))?).map(Some),
        Ok(false) => Ok(None),
        Err(_) => Err(other("expected a wallet journal directory")),
    }
}

pub(crate) fn lock_existing_journal(places: &Places, instance: &[u8; 16]) -> Result<LockedDir<FsDir>, Fail> {
    journal_lock(&journal_dir(&places.profile, instance))?.ok_or(Fail::NoJournal)
}

fn remove_wallet_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Only the active wallet authorizes a namespace for local display preferences.
pub(super) fn ui_directory(instance: &[u8; 16]) -> String {
    format!("ui-{}", hex(instance))
}

fn transport_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("transport-{}", hex(instance)))
}

pub(crate) fn nostr_factory(
    profile: &Path,
    instance: &[u8; 16],
    launcher: &Launcher,
    report: SharedReport,
) -> Result<NostrFactory, Fail> {
    let data = transport_dir(profile, instance);
    make_private_dir(&data).map_err(|_| other("the transport directory could not be made"))?;
    let data_dir = data
        .to_str()
        .ok_or_else(|| other("the profile path is not text"))?
        .to_string();
    let launcher = Launcher { data_dir, ..launcher.clone() };
    Ok(Box::new(move |spec| Ok(Box::new(HostMailbox::start(&launcher, spec, report.clone())))))
}

/// The Nostr transport that carries GlauxMail punch signals: its own
/// directory and its own report, so the wallet's messenger status is not
/// mixed with it.
pub(crate) fn signal_factory(profile: &Path, instance: &[u8; 16], launcher: &Launcher) -> Option<NostrFactory> {
    if launcher.invalid_preferences {
        return None;
    }
    let data = glaux_dir(profile, instance).join("signal");
    make_private_dir(&data).ok()?;
    let data_dir = data.to_str()?.to_string();
    let launcher = Launcher { data_dir, ..launcher.clone() };
    let report = SharedReport::default();
    Some(Box::new(move |spec| Ok(Box::new(HostMailbox::start(&launcher, spec, report.clone())))))
}

pub(crate) fn glaux_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("glaux-{}", hex(instance)))
}

pub(super) fn exchange_dir(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("exchange-{}", hex(instance)))
}

pub(super) fn create_directory(path: &Path, recursive: bool) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

fn make_private_dir(path: &Path) -> std::io::Result<()> {
    create_directory(path, true)
}

#[cfg(windows)]
fn protector(_places: &Places, _secrets: &Secrets) -> fly_paycore_guard_os::Dpapi {
    fly_paycore_guard_os::Dpapi
}

#[cfg(not(windows))]
fn protector(places: &Places, secrets: &Secrets) -> wrap::Wrap {
    wrap::Wrap {
        profile: secrets.guard_wrap.clone(),
        device: places.device_key.clone(),
    }
}

/// Where the operating system keeps no keys for us, the guard's key is
/// wrapped with a key from the profile. That alone ties the guard to the
/// password and not to the device: a profile copied together with its guard
/// directory is not noticed as moved. Where whoever started the host has a
/// key the device keeps (Android: a key of the Keystore, which does not
/// leave the phone), the guard's key is wrapped with that key over the
/// profile's: a copy on another device does not open, and the wallet says
/// its guard is not its own.
#[cfg(not(windows))]
mod wrap {
    use chacha20poly1305::aead::{Aead, KeyInit};
    use chacha20poly1305::XChaCha20Poly1305;
    use fly_paycore_guard_os::Protector;
    use std::io;
    use zeroize::Zeroizing;

    pub(super) struct Wrap {
        /// The key from the profile.
        pub profile: Zeroizing<[u8; 32]>,
        /// The key the device keeps, if there is one.
        pub device: Option<Zeroizing<[u8; 32]>>,
    }

    fn seal(key: &[u8; 32], plain: &[u8]) -> io::Result<Vec<u8>> {
        let mut nonce = [0u8; 24];
        getrandom::getrandom(&mut nonce).map_err(|_| io::Error::other("no randomness"))?;
        let sealed = XChaCha20Poly1305::new(key.into())
            .encrypt((&nonce).into(), plain)
            .map_err(|_| io::Error::other("wrapping failed"))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn open(key: &[u8; 32], blob: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let (nonce, sealed) = blob
            .split_first_chunk::<24>()
            .ok_or_else(|| io::Error::other("not a wrapped key"))?;
        XChaCha20Poly1305::new(key.into())
            .decrypt(nonce.into(), sealed)
            .map(Zeroizing::new)
            .map_err(|_| io::Error::other("the key does not unwrap"))
    }

    impl Protector for Wrap {
        fn protect(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
            let inner = seal(&self.profile, plain)?;
            match &self.device {
                Some(device) => seal(device, &inner),
                None => Ok(inner),
            }
        }
        fn unprotect(&self, blob: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
            match &self.device {
                Some(device) => open(&self.profile, &open(device, blob)?),
                None => open(&self.profile, blob),
            }
        }
    }
}

fn guard(places: &Places, secrets: &Secrets, reset: bool) -> Result<(OsGuard, Origin), Fail> {
    if DEVICE_KEY_REQUIRED && places.device_key.is_none() {
        return Err(other(if cfg!(target_os = "ios") {
            "The Keychain of this device is unavailable. Restart the wallet after unlocking the device."
        } else {
            "Android Keystore is unavailable. Restart the wallet after unlocking the device."
        }));
    }
    let dir = guard_path(places, &secrets.instance).map_err(|_| other("the guard location could not be determined"))?;
    make_private_dir(&dir).map_err(|_| other("the guard directory could not be made"))?;
    let protector = protector(places, secrets);
    // A good key can lie beside a value that is cut short or altered. The
    // store refuses such a value, so it is a damaged guard as well. Any other
    // failure to read it (no access, a file in use) says nothing about the
    // value: the store reports it, and it is never a reason to replace the key.
    let found = OsGuard::open(&dir, &protector).and_then(|(guard, origin)| match guard.load() {
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Err(GuardError::Damaged),
        _ => Ok((guard, origin)),
    });
    match found {
        Ok(found) => Ok(found),
        Err(GuardError::Foreign | GuardError::Damaged) if reset => {
            OsGuard::reset(&dir, &protector).map_err(|_| other("the guard could not be reset"))
        }
        Err(GuardError::Foreign) => Err(Fail::GuardForeign),
        Err(GuardError::Damaged) => Err(Fail::GuardDamaged),
        Err(GuardError::Io(_)) => Err(other("the guard could not be read")),
    }
}

/// Select the chain for this thread and say what the journal is bound to
/// and how long a coinbase output matures.
fn chain(secrets: &Secrets) -> (Identity, u64) {
    let kind = match secrets.network {
        Network::Main => ChainTypes::Mainnet,
        Network::Test => ChainTypes::Testnet,
        Network::Automated => ChainTypes::AutomatedTesting,
    };
    global::set_local_chain_type(kind);
    let mut hash = [0u8; 32];
    let genesis = match secrets.network {
        Network::Main => grin_core::genesis::genesis_main(),
        Network::Test => grin_core::genesis::genesis_test(),
        Network::Automated => grin_core::genesis::genesis_dev(),
    };
    for (to, from) in hash.iter_mut().zip(genesis.hash().as_bytes()) {
        *to = *from;
    }
    (
        Identity {
            network: secrets.network.tag(),
            genesis: hash,
            instance: secrets.instance,
        },
        global::coinbase_maturity(),
    )
}

/// Where the key to the coins is laid down for the worker to take (ADR-098).
pub(crate) type MoneyKeys = fly_paycore_bridge::KeySlot<ExtKeychain>;

/// The key to the coins, on the heap from its making: handing it over moves a
/// pointer. It is made on a thread of its own, whose stack goes back to the
/// system with whatever the making left there.
pub(crate) fn money_key(secrets: &Secrets) -> Result<Box<ExtKeychain>, Fail> {
    fly_paycore_wallet::on_a_stack_of_its_own(|| keychain(secrets).map(Box::new))
        .ok_or_else(|| other("no thread for the key"))?
}

fn keychain(secrets: &Secrets) -> Result<ExtKeychain, Fail> {
    ExtKeychain::from_seed(&secrets.seed, secrets.network != Network::Main)
        .map_err(|_| other("the seed is not usable"))
}

/// Make the journal and guard of a new profile under the profile lease.
/// The returned files are kept only after the caller publishes the vault.
/// `restored` says that the seed is not new: what it was paid before is
/// searched for (specification 7.19).
pub(crate) fn create(
    secrets: &Secrets,
    places: &Places,
    setup: &Setup,
    extra: &Value,
    restored: bool,
    copy: Option<&WalletSnapshot>,
    mut unpublished: creation::UnpublishedProfile,
) -> Result<(creation::UnpublishedProfile, Option<Restored>), Fail> {
    let (identity, maturity) = chain(secrets);
    let keychain = keychain(secrets)?;
    let journal = journal_dir(&places.profile, &secrets.instance);
    unpublished.create_dir(journal).map_err(|_| other("the wallet directory could not be made"))?;
    creation::checkpoint(extra, "after_journal_dir");
    let locked = lock_existing_journal(places, &secrets.instance)?;
    unpublished.create_dir(places.guard_root.join(hex(&secrets.instance)))
        .map_err(|_| other("the guard directory could not be made"))?;
    creation::checkpoint(extra, "after_guard_dir");
    let (guard, _) = guard(places, secrets, false)?;
    let root = RootKey::new(*secrets.root);
    let mut core = Core::create_locked(locked, guard, &root, identity, keychain.clone(), secrets.account, maturity)
        .map_err(|_| other("the journal could not be created"))?;
    let taken = copy.map(|copy| {
        let own = core.receive_address().map_err(|_| other("the address could not be made"))?;
        if hex(&own) != copy.address {
            return Err(Fail::OtherWallet);
        }
        core.transfer_restore(copy).map_err(|_| other("the copy could not be written"))
    }).transpose()?;
    creation::checkpoint(extra, "after_transfer");
    if restored {
        core.old_search_start().map_err(|_| other("the journal could not be written"))?;
    } else {
        // New words: nothing was ever handed out under them, so the
        // standard keys m/0/0/n start at 0. Restored words get their
        // counter after the search (`standard_keys_settle`).
        core.standard_keys_from(0).map_err(|_| other("the journal could not be written"))?;
    }
    if let Some(after_create) = setup.after_create {
        after_create(&mut core, &keychain, extra).map_err(Fail::Other)?;
    }
    Ok((unpublished, taken))
}

/// Open the journal of an existing profile and put the bridge around it.
pub(crate) fn open(
    secrets: &Secrets,
    places: &Places,
    setup: &Setup,
    reset_guard: bool,
    report: &SharedReport,
    chain_report: &crate::chain::SharedChainReport,
    routes: fly_paycore_bridge::PersonRoutes,
) -> Result<(HostBridge, Opened), Fail> {
    let (identity, maturity) = chain(secrets);
    let keychain = money_key(secrets)?;
    // Keep the legacy lock from before guard preparation through the open
    // wallet's lifetime. The profile lease is held by the caller.
    let locked = lock_existing_journal(places, &secrets.instance)?;
    let (guard, guard_key) = guard(places, secrets, reset_guard)?;
    let root = RootKey::new(*secrets.root);
    let (core, found) = Core::open_boxed(locked, guard, &root, identity, keychain, maturity).map_err(|e| match e {
        fly_paycore_wallet::CoreError::Open(why) => Fail::Other(format!("the journal did not open: {why}")),
        _ => other("the journal did not open"),
    })?;
    // with a chain program the chain is that process; without one it is
    // what the build of this program provides (the product: nothing known)
    let own_point = places.chain.as_ref().map(|_| {
        crate::own_point::OwnPoint::new(&places.profile, secrets)
            .map(std::sync::Arc::new)
            .map_err(|_| other("the saved starting point could not be prepared"))
    }).transpose()?;
    let link = match &places.chain {
        Some(given) => {
            let data = chain_dir(&places.profile, &secrets.instance);
            make_private_dir(&data).map_err(|_| other("the chain directory could not be made"))?;
            // a new wallet need not download what a neighbour has; without
            // it the chain is fetched as ever
            let _ = neighbour_chain::take(&places.profile, &data, identity.network);
            let data_dir = data
                .to_str()
                .ok_or_else(|| other("the profile path is not text"))?
                .to_string();
            let launcher = crate::chain::ChainLauncher {
                program: given.program.clone(),
                peers: given.peers.clone(),
                data_dir,
                own_point: own_point.clone(),
                network: identity.network,
                genesis: identity.genesis,
                retry: given.retry,
                tor_off: given.tor_off.clone(),
                clock: places.clock.clone(),
            };
            Some(crate::chain::Link::start(launcher, chain_report.clone()))
        }
        None => None,
    };
    let ChainPorts {
        broadcaster,
        clock,
        chain,
    } = match &link {
        Some(link) => ChainPorts {
            broadcaster: Box::new(link.clone()),
            clock: Box::new(link.clone()),
            chain: Box::new(link.clone()),
        },
        None => (setup.ports)(),
    };
    let glaux_dir = glaux_dir(&places.profile, &secrets.instance);
    let glaux = if make_private_dir(&glaux_dir).is_ok() {
        let glaux = crate::glaux::Glaux::new_with_routes(&secrets.root, secrets.network.tag(), core.receive_address().ok(), glaux_dir, &routes)
            .map_err(|_| other("GlauxMail keys could not be derived"))?
            .with_connection(places.tor.clone(), places.clock.clone());
        #[cfg(feature = "test-chain")]
        let glaux = glaux.with_test_sam(setup.allow_automated);
        Some(glaux)
    } else {
        None
    };
    let mut bridge = Bridge::new(
        core,
        Ports {
            local: places.clock.clone(),
            broadcaster,
            clock,
            chain,
            codec: Box::new(JsonCodec),
            mailbox: None,
        },
    );
    bridge.set_person_routes(routes);
    bridge.set_slatepack(true);
    bridge.set_auto_receive_default(true);
    if let Some(glaux) = glaux {
        bridge.set_glaux_mailbox(Box::new(glaux));
    }
    if let Some(link) = link {
        bridge.set_chain_feed(Box::new(link));
    }
    if let Some(given) = &places.onion {
        let data = onion_dir(&places.profile, &secrets.instance);
        make_private_dir(&data).map_err(|_| other("the Tor directory could not be made"))?;
        let data_dir = data
            .to_str()
            .ok_or_else(|| other("the profile path is not text"))?
            .to_string();
        let given = crate::onion::OnionProgram { data_dir, ..given.clone() };
        bridge.set_onion_factory(Box::new(move |secret, public| Ok(Box::new(crate::onion::HostOnion::start(&given, secret, public)))));
    }
    let mut nostr_settings_changed = false;
    if let Some(nostr) = places.nostr.as_ref().filter(|nostr| nostr.enabled) {
        let factory = nostr_factory(&places.profile, &secrets.instance, &nostr.launcher, report.clone())?;
        let signal = signal_factory(&places.profile, &secrets.instance, &nostr.launcher)
            .map(|factory| -> fly_paycore_bridge::ports::MailboxFactory { factory });
        nostr_settings_changed = !bridge.replace_nostr(Some(factory), signal, || {
            super::saved_relay_preferences(&places.profile) == nostr.preferences
        });
    }
    Ok((
        bridge,
        Opened {
            witnesses: crate::module_file::RouteWitnesses::load(places, secrets),
            nostr_settings_changed,
            guard: found.guard,
            recovered: found.recovered,
            guard_key,
            own_point,
        },
    ))
}

#[cfg(test)]
mod device_key_tests {
    use super::binding;

    #[test]
    fn a_phone_without_its_key_is_not_bound_to_the_password() {
        for (os_user, required, has_key, says) in [
            (true, false, false, "os_user"),
            (false, true, true, "device"),
            (false, false, true, "device"),
            (false, true, false, "unavailable"),
            (false, false, false, "password"),
        ] {
            assert_eq!(binding(os_user, required, has_key), says, "{os_user} {required} {has_key}");
        }
    }
}
