//! The OS-keyed guard with a stand-in for the platform, and with DPAPI on
//! Windows.
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;

use checked::{Checked, CheckedError, TestResult};
#[path = "../../../test-support/temp.rs"]
mod temp;
use temp::Temp;
use fly_paycore_guard_os::{OpenError, Origin, OsGuard, Protector};
use fly_paycore_store::{FsDir, Guard, GuardCheck, GuardValue, Identity, RootKey, Store};
use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        Temp::make("fly-guard-os", tag, Some("os"))
    }
    fn os(&self) -> PathBuf {
        self.0.join("os")
    }
    fn wallet(&self) -> PathBuf {
        self.0.join("wallet")
    }
}

/// Stands in for the platform: wraps with a per-"machine" secret and a
/// checksum, and remembers the secrets it was shown.
struct Machine {
    secret: u8,
    seen: RefCell<Vec<Vec<u8>>>,
    broken: bool,
}
impl Machine {
    fn new(secret: u8) -> Machine {
        Machine {
            secret,
            seen: RefCell::new(vec![]),
            broken: false,
        }
    }
    fn sum(&self, body: &[u8]) -> u8 {
        body.iter()
            .fold(self.secret, |a, b| a.wrapping_mul(31).wrapping_add(*b))
    }
}
impl Protector for Machine {
    fn protect(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        self.seen.borrow_mut().push(plain.to_vec());
        let mut out: Vec<u8> = plain.iter().map(|b| b ^ self.secret ^ 0x5A).collect();
        if self.broken {
            out.reverse();
        }
        let sum = self.sum(&out);
        out.push(sum);
        out.push(self.secret.wrapping_mul(7));
        Ok(out)
    }
    fn unprotect(&self, blob: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "not ours");
        let (owner, rest) = blob.split_last().ok_or_else(denied)?;
        let (sum, body) = rest.split_last().ok_or_else(denied)?;
        if *owner != self.secret.wrapping_mul(7) || *sum != self.sum(body) {
            return Err(denied());
        }
        Ok(Zeroizing::new(
            body.iter().map(|b| b ^ self.secret ^ 0x5A).collect(),
        ))
    }
}

fn value(n: u8) -> GuardValue {
    GuardValue {
        next_seq: u64::from(n),
        tail: [n; 32],
    }
}
fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}
fn files(dir: &Path) -> TestResult<Vec<(String, Vec<u8>)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).checked()? {
        let entry = entry.checked()?;
        entries.push((
            entry.file_name().to_string_lossy().into_owned(),
            fs::read(entry.path()).checked()?,
        ));
    }
    entries.sort();
    Ok(entries)
}

#[test]
fn key_is_created_once_and_never_stored_in_the_clear() -> TestResult {
    let t = Temp::new("create")?;
    let m = Machine::new(11);
    let (g, origin) = OsGuard::open(&t.os(), &m).checked()?;
    assert_eq!(origin, Origin::Created);
    assert_eq!(g.load().checked()?, None);
    g.store(&value(5)).checked()?;
    assert_eq!(g.load().checked()?, Some(value(5)));
    drop(g);

    let key = m.seen.borrow().first().cloned().checked()?;
    assert_eq!(key.len(), 32);
    assert!(key.iter().any(|b| *b != 0), "the key is not random");
    let on_disk = files(&t.os())?;
    assert_eq!(
        on_disk.len(),
        2,
        "{:?}",
        on_disk.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    for (name, bytes) in &on_disk {
        assert!(!contains(bytes, &key), "{name} holds the key in the clear");
        assert!(
            !contains(bytes, key.get(..8).checked()?),
            "{name} holds part of the key"
        );
    }

    // the same machine opens the same key and reads the same value
    let (g, origin) = OsGuard::open(&t.os(), &m).checked()?;
    assert_eq!(origin, Origin::Existing);
    assert_eq!(g.load().checked()?, Some(value(5)));
    assert_eq!(m.seen.borrow().len(), 1, "a second key was made");
    g.store(&value(6)).checked()?;
    let (g, _) = OsGuard::open(&t.os(), &m).checked()?;
    assert_eq!(g.load().checked()?, Some(value(6)));

    // two guards never share a key
    let t2 = Temp::new("create2")?;
    let m2 = Machine::new(11);
    OsGuard::open(&t2.os(), &m2).checked()?;
    assert_ne!(m2.seen.borrow().first().cloned().checked()?, key);
    Ok(())
}

#[test]
fn a_profile_from_another_machine_is_reported_and_left_untouched() -> TestResult {
    let t = Temp::new("foreign")?;
    let home = Machine::new(11);
    let (g, _) = OsGuard::open(&t.os(), &home).checked()?;
    g.store(&value(9)).checked()?;
    drop(g);
    let before = files(&t.os())?;

    let elsewhere = Machine::new(12);
    assert!(matches!(
        OsGuard::open(&t.os(), &elsewhere),
        Err(OpenError::Foreign)
    ));
    assert_eq!(files(&t.os())?, before, "a refused open changed the files");
    assert!(
        elsewhere.seen.borrow().is_empty(),
        "a key was made silently"
    );
    // at home everything still works
    let (g, origin) = OsGuard::open(&t.os(), &home).checked()?;
    assert_eq!(
        (origin, g.load().checked()?),
        (Origin::Existing, Some(value(9)))
    );
    drop(g);

    // the host decides to start over on the new machine
    let (g, origin) = OsGuard::reset(&t.os(), &elsewhere).checked()?;
    assert_eq!(origin, Origin::Reset);
    assert_eq!(
        g.load().checked()?,
        None,
        "the old value must not be trusted"
    );
    g.store(&value(1)).checked()?;
    drop(g);
    let (g, origin) = OsGuard::open(&t.os(), &elsewhere).checked()?;
    assert_eq!(
        (origin, g.load().checked()?),
        (Origin::Existing, Some(value(1)))
    );
    assert!(matches!(
        OsGuard::open(&t.os(), &home),
        Err(OpenError::Foreign)
    ));
    Ok(())
}

#[test]
fn damaged_key_files_are_refused_without_panic() -> TestResult {
    let t = Temp::new("damaged")?;
    let m = Machine::new(11);
    let (g, _) = OsGuard::open(&t.os(), &m).checked()?;
    g.store(&value(3)).checked()?;
    drop(g);
    let path = t.os().join("guard.key");
    let good = fs::read(&path).checked()?;
    let made = m.seen.borrow().len();

    let check = |bytes: &[u8], what: &str| -> TestResult {
        fs::write(&path, bytes).checked()?;
        match OsGuard::open(&t.os(), &m) {
            Err(OpenError::Damaged) | Err(OpenError::Foreign) => Ok(()),
            Ok(_) => Err(format!("{what}: accepted").into()),
            Err(OpenError::Io(e)) => Err(format!("{what}: {e}").into()),
        }
    };
    for i in 0..good.len() {
        let mut bad = good.clone();
        *bad.get_mut(i).checked()? ^= 1;
        check(&bad, &format!("byte {i}"))?;
    }
    for n in 0..good.len() {
        check(good.get(..n).checked()?, &format!("length {n}"))?;
    }
    let mut long = good.clone();
    long.push(0);
    check(&long, "one byte longer")?;
    check(&vec![0xAB; 1 << 20], "a megabyte of noise")?;
    let mut huge = b"FLYGKW01".to_vec();
    huge.extend_from_slice(&u32::MAX.to_le_bytes());
    check(&huge, "length field of four gigabytes")?;
    let mut zero = b"FLYGKW01".to_vec();
    zero.extend_from_slice(&0u32.to_le_bytes());
    check(&zero, "empty blob")?;
    assert_eq!(
        m.seen.borrow().len(),
        made,
        "a damaged file led to a new key"
    );

    fs::write(&path, &good).checked()?;
    let (g, origin) = OsGuard::open(&t.os(), &m).checked()?;
    assert_eq!(
        (origin, g.load().checked()?),
        (Origin::Existing, Some(value(3)))
    );
    // a changed value file is an error, not "no value"
    let dat = files(&t.os())?
        .into_iter()
        .find(|f| f.0.ends_with(".dat"))
        .checked()?;
    let mut bad = dat.1.clone();
    *bad.get_mut(20).checked()? ^= 1;
    fs::write(t.os().join(&dat.0), &bad).checked()?;
    assert_eq!(g.load().checked_error()?.kind(), io::ErrorKind::InvalidData);
    Ok(())
}

#[test]
fn a_key_that_would_not_open_again_is_never_relied_on() -> TestResult {
    let t = Temp::new("roundtrip")?;
    let mut m = Machine::new(11);
    m.broken = true;
    assert!(matches!(OsGuard::open(&t.os(), &m), Err(OpenError::Io(_))));
    assert!(files(&t.os())?.is_empty(), "a useless key was written");
    Ok(())
}

fn id() -> Identity {
    Identity {
        network: 2,
        genesis: [1; 32],
        instance: [2; 16],
    }
}

/// End to end with the journal: the wallet directory and the guard directory
/// arrive on another machine; after the host resets the key the store sees a
/// journal without a guard and demands recovery.
#[test]
fn a_moved_wallet_requires_recovery() -> TestResult {
    let t = Temp::new("moved")?;
    let root = RootKey::new([3; 32]);
    let home = Machine::new(11);
    let (g, _) = OsGuard::open(&t.os(), &home).checked()?;
    let mut s = Store::create(FsDir::new(&t.wallet()).checked()?, g, &root, id()).checked()?;
    s.commit_sealed(2, b"one").checked()?;
    drop(s);
    let (g, _) = OsGuard::open(&t.os(), &home).checked()?;
    let o = Store::open(FsDir::new(&t.wallet()).checked()?, g, &root, id()).checked()?;
    assert_eq!(o.guard, GuardCheck::Match);
    drop(o);

    let elsewhere = Machine::new(12);
    assert!(matches!(
        OsGuard::open(&t.os(), &elsewhere),
        Err(OpenError::Foreign)
    ));
    let (g, _) = OsGuard::reset(&t.os(), &elsewhere).checked()?;
    let o = Store::open(FsDir::new(&t.wallet()).checked()?, g, &root, id()).checked()?;
    assert_eq!(o.guard, GuardCheck::Missing);
    assert!(o.guard.recovery_required());
    Ok(())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use fly_paycore_guard_os::Dpapi;

    #[test]
    fn dpapi_wraps_for_this_user_and_refuses_altered_blobs() -> TestResult {
        let secret = [0x6Bu8; 32];
        let blob = Dpapi.protect(&secret).checked()?;
        assert!(blob.len() > secret.len());
        assert!(
            !contains(&blob, &secret),
            "the blob holds the secret in the clear"
        );
        assert_eq!(Dpapi.unprotect(&blob).checked()?.as_slice(), &secret);
        // wrapping twice gives different blobs that both open
        let again = Dpapi.protect(&secret).checked()?;
        assert_ne!(again, blob);
        assert_eq!(Dpapi.unprotect(&again).checked()?.as_slice(), &secret);
        // altered, truncated and foreign data are refused, never a panic
        let mut refused = false;
        for i in (0..blob.len()).step_by(7) {
            let mut bad = blob.clone();
            *bad.get_mut(i).checked()? ^= 0x40;
            match Dpapi.unprotect(&bad) {
                Err(_) => refused = true,
                Ok(plain) => assert_eq!(plain.as_slice(), &secret, "byte {i} changed the secret"),
            }
        }
        assert!(refused, "no altered blob was refused");
        let half = blob.len().checked_div(2).checked()?;
        assert!(Dpapi.unprotect(blob.get(..half).checked()?).is_err());
        assert!(Dpapi.unprotect(&[]).is_err());
        assert!(Dpapi.unprotect(&[0u8; 64]).is_err());
        Ok(())
    }

    #[test]
    fn os_guard_on_dpapi() -> TestResult {
        let t = Temp::new("dpapi")?;
        let (g, origin) = OsGuard::open(&t.os(), &Dpapi).checked()?;
        assert_eq!(origin, Origin::Created);
        assert_eq!(g.load().checked()?, None);
        g.store(&value(7)).checked()?;
        drop(g);
        let (g, origin) = OsGuard::open(&t.os(), &Dpapi).checked()?;
        assert_eq!(
            (origin, g.load().checked()?),
            (Origin::Existing, Some(value(7)))
        );
        drop(g);

        // a key wrapped by something else is foreign to DPAPI
        let key_file = t.os().join("guard.key");
        let mut bad = fs::read(&key_file).checked()?;
        let last = bad.len().checked_sub(1).checked()?;
        let half = last.checked_div(2).checked()?;
        *bad.last_mut().checked()? ^= 0xFF;
        *bad.get_mut(half).checked()? ^= 0xFF;
        fs::write(&key_file, &bad).checked()?;
        assert!(matches!(
            OsGuard::open(&t.os(), &Dpapi),
            Err(OpenError::Foreign) | Err(OpenError::Damaged)
        ));
        let (g, origin) = OsGuard::reset(&t.os(), &Dpapi).checked()?;
        assert_eq!((origin, g.load().checked()?), (Origin::Reset, None));

        // with the journal
        let root = RootKey::new([3; 32]);
        let mut s = Store::create(FsDir::new(&t.wallet()).checked()?, g, &root, id()).checked()?;
        s.commit_sealed(2, b"one").checked()?;
        drop(s);
        let (g, _) = OsGuard::open(&t.os(), &Dpapi).checked()?;
        let o = Store::open(FsDir::new(&t.wallet()).checked()?, g, &root, id()).checked()?;
        assert_eq!(o.guard, GuardCheck::Match);
        Ok(())
    }
}

/// An interrupted write leaves its temporary file. The next one replaces it.
#[test]
fn a_left_temporary_key_file_is_replaced() -> TestResult {
    let t = Temp::new("left-tmp")?;
    fs::create_dir_all(t.os()).checked()?;
    fs::write(t.os().join("guard.key.tmp"), b"left by an interrupted write").checked()?;
    let machine = Machine::new(9);
    let (_guard, origin) = OsGuard::open(&t.os(), &machine).checked()?;
    assert_eq!(origin, Origin::Created);
    assert!(!t.os().join("guard.key.tmp").exists());
    let (_guard, origin) = OsGuard::open(&t.os(), &machine).checked()?;
    assert_ne!(origin, Origin::Created);
    Ok(())
}

#[cfg(unix)]
#[test]
fn the_key_file_is_for_its_owner_only_and_not_a_link() -> TestResult {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let t = Temp::new("unix-key")?;
    fs::create_dir_all(t.os()).checked()?;
    let outside = t.wallet();
    fs::write(&outside, b"must stay").checked()?;
    symlink(&outside, t.os().join("guard.key.tmp")).checked()?;
    let machine = Machine::new(9);
    let _guard = OsGuard::open(&t.os(), &machine).checked()?;
    assert_eq!(fs::read(&outside).checked()?, b"must stay");
    let key = t.os().join("guard.key");
    assert_eq!(fs::metadata(&key).checked()?.permissions().mode() & 0o777, 0o600);
    let moved = t.os().join("moved.key");
    fs::rename(&key, &moved).checked()?;
    symlink(&moved, &key).checked()?;
    assert!(matches!(OsGuard::open(&t.os(), &machine), Err(OpenError::Io(_))));
    Ok(())
}
