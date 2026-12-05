"""Prepare locked registry sources for GrinSight's release binaries. Python 3.11+."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import tomllib


SOURCE = Path(__file__).resolve().parents[1]
GROUPS = {
    "vendor-crates": ("paycore/host", "chain/fly-chain", "onion"),
    "ui/vendor-crates": ("ui/app",),
    "transport/vendor-sets/nostr-tor": (
        "transport/mailbox-nostr", "transport/board-nostr",
        "transport/exchange-orkoswap", "tools-board/board-key",
    ),
}
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def locked_packages(roots):
    packages = {}
    for root in roots:
        with (SOURCE / root / "Cargo.lock").open("rb") as lock:
            for entry in tomllib.load(lock)["package"]:
                if "source" not in entry:  # Source-controlled path dependencies.
                    continue
                label = f"{entry['name']}-{entry['version']}"
                if entry["source"] != REGISTRY or not entry.get("checksum"):
                    raise ValueError(f"{root}: no supported registry checksum for {label}")
                checksum = entry["checksum"]
                if packages.setdefault(label, checksum) != checksum:
                    raise ValueError(f"Conflicting lockfile checksums for {label}")
    return packages


def check_entry(path, directory=False):
    info = path.lstat()
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    if not expected(info.st_mode) or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"{path}: expected an ordinary {'directory' if directory else 'file'}")


def verify(directory, packages, complete=False):
    labels = set(packages)
    if complete:
        labels.update(path.name for path in directory.iterdir())
    digest = hashlib.sha256()
    for label in sorted(labels):
        package = directory / label
        check_entry(package, directory=True)
        index_path = package / ".cargo-checksum.json"
        check_entry(index_path)
        index_bytes = index_path.read_bytes()
        index = json.loads(index_bytes)
        if label in packages and index.get("package") != packages[label]:
            raise ValueError(f"{package}: registry checksum differs from Cargo.lock")
        files = index["files"]
        seen = {".cargo-checksum.json": hashlib.sha256(index_bytes).hexdigest()}
        directories = {}
        for parent, dirs, names in os.walk(package, onerror=raise_error):
            parent = Path(parent)
            for sub in dirs:
                path = parent / sub
                check_entry(path, directory=True)
                directories[path.relative_to(package).as_posix()] = None
            for name in names:
                path = parent / name
                relative = path.relative_to(package).as_posix()
                if relative == ".cargo-checksum.json":
                    continue
                check_entry(path)
                if relative not in files:
                    raise ValueError(f"{path}: unexpected file")
                with path.open("rb") as stream:
                    actual = hashlib.file_digest(stream, "sha256").hexdigest()
                    if actual != files[relative]:
                        raise ValueError(f"{path}: source file checksum mismatch")
                seen[relative] = actual
        missing = files.keys() - seen
        if missing:
            raise ValueError(f"{package}: missing {min(missing)}")
        for relative, file_hash in sorted((seen | directories).items()):
            record = json.dumps([label, relative, file_hash], separators=(",", ":"))
            digest.update(record.encode("ascii") + b"\n")
    return digest.hexdigest()


def raise_error(error):
    raise error


def prepare(destination, roots, packages, offline=False):
    if destination.exists() or destination.is_symlink():
        verify(destination, packages)
        print(f"Verified {len(packages)} locked packages in {destination}", flush=True)
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    # Place the completed registry on the same volume, then rename it into place.
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".cargo-prepare-") as staging:
        registry = Path(staging) / "registry"
        cmd = ["cargo", "vendor", "--locked", "--versioned-dirs",
               "--manifest-path", str(SOURCE / roots[0] / "Cargo.toml")]
        if offline:
            cmd.append("--offline")
        for root in roots[1:]:
            cmd.extend(["--sync", str(SOURCE / root / "Cargo.toml")])
        cmd.append(str(registry))
        # Cargo discovers configuration from cwd. The project's offline directory
        # does not exist on first use. Keep the user's Cargo home and TLS settings.
        with tempfile.TemporaryDirectory() as neutral:
            subprocess.run(cmd, cwd=neutral, env={**os.environ, "CARGO_NET_OFFLINE": "true" if offline else "false"},
                           check=True)
        verify(registry, packages)
        registry.rename(destination)
        print(f"Prepared {len(packages)} locked packages in {destination}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("list", "prepare", "verify", "fingerprint"),
                        help="Only 'prepare' can access the network; it never builds programs.")
    parser.add_argument("--trusted-fingerprint", metavar="SHA256",
                        help="Authenticate the complete vendor sets against a separately obtained digest.")
    parser.add_argument("--offline", action="store_true", help="Prepare using only the local Cargo cache.")
    args = parser.parse_args()
    if args.offline and args.mode != "prepare":
        parser.error("--offline applies to prepare")
    if args.trusted_fingerprint is not None and (args.mode != "verify" or
                                                not re.fullmatch(r"[0-9a-fA-F]{64}", args.trusted_fingerprint)):
        parser.error("--trusted-fingerprint requires verify and a SHA-256 digest")
    all_sets = hashlib.sha256(b"grinsight-vendor-v1\n")
    complete = args.mode == "fingerprint" or args.trusted_fingerprint is not None
    for group, roots in sorted(GROUPS.items()):
        packages = locked_packages(roots)
        directory = SOURCE / group
        if args.mode == "list":
            print(f"{group}: {len(packages)} registry packages ({', '.join(roots)})")
        elif args.mode == "prepare":
            prepare(directory, roots, packages, offline=args.offline)
        else:
            fingerprint = verify(directory, packages, complete=complete)
            all_sets.update(f"{group} {fingerprint}\n".encode("ascii"))
            if args.mode == "verify":
                print(f"Verified {len(packages)} locked packages in {directory}", flush=True)
    if args.mode == "fingerprint":
        print(all_sets.hexdigest())
    elif args.trusted_fingerprint:
        if all_sets.hexdigest() != args.trusted_fingerprint.lower():
            parser.exit(1, "Vendor fingerprint differs from the trusted preparer's digest.\n")
        print(f"Verified trusted vendor fingerprint {all_sets.hexdigest()}")


if __name__ == "__main__":
    main()
