"""Explicit network preparation for a fresh macOS builder. Never run by build-macos.sh."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


SOURCE = Path(__file__).resolve().parents[1]


def fetch(base, directory, name, digest):
    if not re.fullmatch(r"[a-z0-9_.-]+\.tar\.gz", name) or not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("Invalid archive pin")
    directory.mkdir(parents=True, exist_ok=True)
    dest = directory / name
    if dest.is_symlink():
        raise ValueError(f"Unexpected archive link: {name}")
    with tempfile.TemporaryDirectory(dir=directory) as temp:
        path = dest if dest.exists() else Path(temp) / name
        if path != dest:
            subprocess.run(["curl", "--proto", "=https", "--proto-redir", "=https", "--fail",
                            "--location", "--retry", "2", "--output", path, f"{base}/{name}"], check=True)
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                raise ValueError(f"Incorrect SHA-256: {name}")
        if path != dest:
            path.rename(dest)
    print(f"Verified {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--without-skia", action="store_true", help="the SwiftUI window needs only the Tor archive")
    without_skia = parser.parse_args().without_skia
    target = subprocess.check_output(
        ["awk", "-v", "field=mac", "-f", SOURCE / "package-version.awk", SOURCE / "ui/app/src/lib.rs"],
        text=True).strip()
    arch = os.getenv("GRINSIGHT_MAC_ARCH") or "arm64"
    if arch not in ("arm64", "x86_64"):
        raise ValueError(f"Unknown macOS processor: {arch}")
    if arch == "x86_64":
        target = "macos-x64"
    if target not in ("macos-arm64", "macos-x64", "macos-universal"):
        raise ValueError(f"Unknown macOS target: {target}")
    cache = Path.home() / ".cache/grinsight"
    skia = json.loads((SOURCE / "skia-pins.json").read_text(encoding="utf-8"))
    tag = skia["tag"]
    tor = dict(line.split("=", 1) for line in
               (SOURCE / "tools-release/tor-bundle.txt").read_text(encoding="ascii").splitlines())
    version = tor["version"]
    if not all(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value) for value in (tag, version)):
        raise ValueError("Invalid pinned archive version")
    architectures = {"macos-arm64": ("aarch64",), "macos-x64": ("x86_64",),
                     "macos-universal": ("aarch64", "x86_64")}[target]
    for arch in architectures:
        if not without_skia:
            pin = skia["archives"][f"{arch}-apple-darwin"]
            fetch(f"https://github.com/rust-skia/skia-binaries/releases/download/{tag}",
                  Path(os.getenv("GRINSIGHT_SKIA_CACHE", cache / "skia")) / tag, pin["name"], pin["sha256"])
        fetch(f"https://archive.torproject.org/tor-package-archive/torbrowser/{version}",
              Path(os.getenv("GRINSIGHT_TOR_BUNDLE_DIR", cache / "tor")),
              f"tor-expert-bundle-macos-{arch}-{version}.tar.gz", tor[f"macos-{arch}"])


if __name__ == "__main__":
    main()
