"""Offline Windows compatibility test. Only creates isolated disposable Testnet data."""
import argparse
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess

from check_import_and_sync import Host, Refused, require
from check_portable_upgrade import inventory, sha, temporary_install


PORTABLE_055 = "842e50cd3032e84a44860792405c33bae0e4bf01b0d35b08b7ec46ae9e475c36"
ACTIVATE = "contact_v2::tests::vault_tests::persist_contact_on_legacy_testnet_copy"


def exercise(args, root):
    wallet = root / "portable"
    profile = wallet / "data" / "profile"
    profile.parent.mkdir(parents=True)
    (profile.parent / "ui.txt").write_text("lang=en\ntor=off\nnostr=off\n", encoding="utf-8")
    local, roaming = root / "local", root / "roaming"
    local.mkdir()
    roaming.mkdir()
    env = dict(os.environ, LOCALAPPDATA=str(local), APPDATA=str(roaming))
    package = wallet / "GrinSight.exe"
    shutil.copyfile(args.portable, package)
    require(sha(package) == PORTABLE_055, "expected the published Windows portable 0.5.5")
    subprocess.run([package, "--prepare-only"], cwd=wallet, env=env,
                   check=True, timeout=120, capture_output=True)
    hosts = [p for p in local.glob("*/portable-runtime/*/bin/*.exe")
             if p.name in ("fly-paycore-host.exe", "grinsight-host.exe")
             and p.resolve().is_relative_to(local)]
    require(len(hosts) == 1, "expected one isolated 0.5.5 host")

    def old():
        return Host(hosts[0], args.stub, wallet, env, f"dir:{root / 'chain'}", profile=profile)

    password = secrets.token_urlsafe()

    def save_or_verify(*, decline=False):
        fixture = dict(env, GS_TEST_PROFILE_V2=str(profile), GS_TEST_PASSWORD_V2=password)
        fixture.pop("GS_TEST_DECLINE_UPGRADE", None)
        if decline:
            fixture["GS_TEST_DECLINE_UPGRADE"] = "1"
        result = subprocess.run(
            [args.tests, ACTIVATE, "--ignored", "--exact", "--test-threads=1"],
            cwd=wallet, timeout=90, capture_output=True,
            env=fixture,
        )
        require(result.returncode == 0 and b"1 passed" in result.stdout,
                "the contact fixture must run exactly once and pass")
        require(json.loads((profile / "profile.json").read_bytes())["version"] == (1 if decline else 2),
                "unexpected profile version after the contact decision")

    with old() as host:
        host.call("host.profile.create", {"network": "test", "password": password})
    with old() as host:
        host.call("host.unlock", {"password": password})
    print("PASS 0.5.5 opens its own profile", flush=True)
    before = inventory(wallet)
    save_or_verify(decline=True)
    require(inventory(wallet) == before, "declining the upgrade modified the profile")
    with old() as host:
        host.call("host.unlock", {"password": password})
    print("PASS no consent leaves all files unchanged and 0.5.5 still opens the profile", flush=True)
    save_or_verify()
    baseline = inventory(wallet)
    for reset in (False, True):
        with old() as host:
            try:
                host.call("host.unlock", {"password": password, "reset_guard": reset})
            except Refused as error:
                require(error.kind == "profile_damaged", "unexpected reason for refusal")
            else:
                raise AssertionError("0.5.5 opened a v2 profile")
        require(inventory(wallet) == baseline, "0.5.5 modified the profile or device guard")
        print(f"PASS 0.5.5 refused without changes, reset_guard={reset}", flush=True)
    save_or_verify()
    print("PASS reopened the saved contact with its channels and verification flags")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--portable", type=Path, required=True)
    parser.add_argument("--stub", type=Path, required=True, help="host-chain-stub.exe")
    parser.add_argument("--tests", type=Path, required=True, help="fly-paycore-host unit test binary")
    args = parser.parse_args()
    args.stub = args.stub.resolve(strict=True)
    args.tests = args.tests.resolve(strict=True)
    require(args.stub.name == "host-chain-stub.exe", "offline chain stub required")
    with temporary_install() as directory:
        exercise(args, directory)
