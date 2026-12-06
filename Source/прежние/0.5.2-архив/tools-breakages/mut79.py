#!/usr/bin/env python3
"""K220–K223 and O83. Make one breakage at a time in a disposable checkout."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

from mut81 import SOURCE, run_case

HOST = ("paycore/host", ["--lib", "--features", "test-chain",
                        "--config", "profile.release.package.fly-paycore-host.opt-level=0"])
LAYOUT = "paycore/host/src/app_layout.rs"
RUST_CASES = [
    (
        (*HOST, "app_layout::tests::a_foreign_directory_is_left_untouched"),
        "directory without the ownership marker is adopted",
        [(LAYOUT, """    let Some(meta) = metadata(&marker)? else {
        return Ok(Ownership::Foreign);
    };""", """    let Some(meta) = metadata(&marker)? else {
        return Ok(Ownership::Ours);
    };""")],
    ),
    (
        (*HOST, "app_layout::tests::portable_uses_the_existing_guard_and_leaves_the_old_profile_alone"),
        "guard is looked up only in the new namespace",
        [(LAYOUT, "(false, true) => Ok(previous),", "(false, true) => Ok(primary),")],
    ),
]
SIGNING = "update/src/lib.rs"
RELEASE_ASSETS = "chain/tips/src/ask/release/assets.rs"
UPDATE = ("update", ["--lib"])
TIPS = ("chain/tips", ["--lib"])
UI = ("ui/app", ["--lib", "--config", "profile.release.package.fly-ui.opt-level=0"])
UPDATE_CASES = [
    (
        (*UPDATE, "tests::an_update_requires_a_valid_signature_before_installation"),
        "a release signature is not verified",
        [(SIGNING, """    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, signed)
        .map_err(|_| Error::Signature)?;""", """    let _ = key;""")],
    ),
    (
        (*UPDATE, "tests::a_signed_older_or_equal_release_is_refused"),
        "a signed older release is accepted",
        [(SIGNING, "if candidate <= installed {", "if candidate == installed {")],
    ),
    (
        (*UPDATE, "tests::an_unlisted_asset_is_refused_even_if_the_manifest_signature_is_valid"),
        "a file absent from the signed list is accepted",
        [(SIGNING, "manifest_digest(manifest, &filename)?.ok_or(Error::AssetMissing)?",
          "manifest_digest(manifest, &filename)?.unwrap_or([0; 32])")],
    ),
    (
        (*TIPS, "ask::release::assets::tests::only_approved_https_release_hosts"),
        "a redirect to an unapproved host is accepted",
        [(RELEASE_ASSETS, """        if !RELEASE_HOSTS.contains(&host) {
            return Err(AssetError::Redirect);
        }
""", "")],
    ),
    (
        (*UI, "update_install::tests::portable_restores_previous_copy_when_restart_fails"),
        "a portable restart failure skips rollback",
        [("ui/app/src/update_install.rs", "start().map_err(|_| undo(&done, InstallError::StartFailed))",
          "start().map_err(|_| InstallError::StartFailed)")],
    ),
]

INSTALLER = SOURCE / "installer" / "grinsight.iss"


def output(command):
    return subprocess.run(command, cwd=SOURCE.parent, capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=90)


def unsafe_uninstall(anchors):
    # the installer of f79cf84, kept as a file: a clone of this repository has no such commit
    prior = (SOURCE / "installer" / "prior" / "grinsight-f79cf84.iss").read_bytes()
    if b"[UninstallDelete]" in prior:
        return False
    if anchors:
        return True
    with tempfile.TemporaryDirectory(prefix="grinsight-uninstall-contract-") as root:
        path = Path(root) / "prior.iss"
        path.write_bytes(prior + b'\n[UninstallDelete]\nType: filesandordirs; Name: "{localappdata}\\GrinSightLight\\data"\n')
        result = output([
            "powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File",
            str(SOURCE / "installer" / "test-installer-contract.ps1"), "-PriorInstallerFile", str(path),
        ])
    caught = result.returncode != 0 and "Prior installer fixture has a custom uninstall deletion." in result.stderr
    print("caught uninstaller would delete profile data" if caught else result.stderr, flush=True)
    return caught


def retired_brand(anchors):
    original = INSTALLER.read_bytes()
    target = b"AppName=GrinSight"
    if original.count(target) != 1:
        return False
    if anchors:
        return True
    try:
        INSTALLER.write_bytes(original.replace(target, target + b" Light", 1))
        result = output([sys.executable, str(SOURCE / "tools-audit" / "check-visible-brand.py")])
    finally:
        INSTALLER.write_bytes(original)
    caught = result.returncode == 1 and "Source/installer/grinsight.iss:" in result.stdout and "GrinSight Light" in result.stdout
    print("caught former name in the installer" if caught else result.stdout + result.stderr, flush=True)
    return caught


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    parser.add_argument("--group", choices=("host", "static", "update"))
    args = parser.parse_args()
    results = []
    if args.group in (None, "host"):
        results.extend(run_case(*case, args.check_anchors) for case in RUST_CASES)
    if args.group in (None, "static"):
        results.extend(case(args.check_anchors) for case in (unsafe_uninstall, retired_brand))
    if args.group in (None, "update"):
        results.extend(run_case(*case, args.check_anchors) for case in UPDATE_CASES)
    label = "anchors found" if args.check_anchors else "breakages caught"
    print(f"{label}: {sum(results)}/{len(results)}", flush=True)
    raise SystemExit(int(not all(results)))
