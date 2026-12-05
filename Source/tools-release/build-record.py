"""Check release inputs and bind package bytes to the reviewed Source tree."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import stat
import subprocess
import sys


SOURCE = Path(__file__).resolve().parents[1]
VENDOR_SETS = ("vendor-crates", "ui/vendor-crates", "transport/vendor-sets/nostr-tor")


def git(*args):
    return subprocess.check_output(["git", "-C", str(SOURCE.parent), *args]).strip()


def reviewed_tree(expected):
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", expected):
        raise ValueError("Set GRINSIGHT_RELEASE_SOURCE_TREE to the reviewed Source tree ID.")
    actual = git("rev-parse", "HEAD:Source").decode("ascii")
    if actual != expected:
        raise ValueError("The checked-out Source tree differs from the reviewed one.")
    status = git("status", "--porcelain=v1", "--untracked-files=all", "--", "Source",
                 ":(exclude)Source/dist-macos/**", ":(exclude)Source/target-macos/**")
    if status:
        raise ValueError("Use a clean Source tree for a release build.")
    return actual


def verify_vendor(expected, allow_registry):
    sets = (SOURCE / name for name in VENDOR_SETS)
    if allow_registry and not any(path.exists() or path.is_symlink() for path in sets):
        return
    if not re.fullmatch(r"[0-9a-fA-F]{64}", expected):
        raise ValueError("Set GRINSIGHT_VENDOR_FINGERPRINT to the trusted preparer's digest.")
    subprocess.run([sys.executable, str(SOURCE / "tools-audit/release-cargo-sources.py"),
                    "verify", "--trusted-fingerprint", expected], check=True)


def write_record(tree, version, target, asset):
    if not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,159}", asset.name) or asset.name.endswith("."):
        raise ValueError("Expected a flat release filename.")
    info = asset.lstat()
    if (not stat.S_ISREG(info.st_mode) or not info.st_size or
            getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError(f"{asset}: expected a nonempty ordinary file")
    with asset.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    receipt = asset.with_name(asset.name + ".build.txt")
    with receipt.open("x", encoding="ascii", newline="\n") as stream:
        stream.write(f"grinsight-build-v1\n{tree}\n{version}\n{target}\n{digest}  {asset.name}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-tree", default=os.environ.get("GRINSIGHT_RELEASE_SOURCE_TREE", ""))
    parser.add_argument("--vendor-fingerprint", default=os.environ.get("GRINSIGHT_VENDOR_FINGERPRINT", ""))
    actions = parser.add_subparsers(dest="action", required=True)
    begin = actions.add_parser("begin", help="Verify the release inputs before building.")
    begin.add_argument("--allow-registry", action="store_true")
    record = actions.add_parser("record", help="Record packages produced by this build.")
    record.add_argument("version")
    record.add_argument("target", choices=("windows-x64", "linux-x86_64", "android-arm64",
                                         "android-x86_64", "macos-universal", "macos-arm64", "source"))
    record.add_argument("assets", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        tree = reviewed_tree(args.source_tree)
        if args.action == "begin":
            verify_vendor(args.vendor_fingerprint, args.allow_registry)
            print(f"Reviewed Source tree {tree}")
        else:
            if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+[A-Z]?", args.version):
                raise ValueError("Expected a release version such as 0.4.8.")
            source = (SOURCE / "ui/app/src/lib.rs").read_text(encoding="utf-8")
            versions = re.findall(r'^pub const APP_VERSION: &str = "([^"]+)";$', source, re.MULTILINE)
            if versions != [args.version]:
                raise ValueError("The receipt version differs from APP_VERSION in the reviewed Source tree.")
            for asset in args.assets:
                write_record(tree, args.version, args.target, asset)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
