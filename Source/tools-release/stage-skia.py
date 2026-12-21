"""Stage Unix Skia inputs from the same pins as stage-skia.ps1, without PowerShell."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import sys
import tempfile


PINS = Path(__file__).resolve().parents[1] / "skia-pins.json"
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin")


def inputs(targets):
    spec = json.loads(PINS.read_text(encoding="utf-8"))
    tag = spec["tag"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("Invalid Skia version")
    pins = []
    for triple in targets:
        if triple not in TARGETS:
            raise ValueError(f"Unsupported Skia target: {triple}")
        pin = spec["archives"][triple]
        pattern = rf"skia-binaries-[0-9a-f]{{20}}-{triple}-[a-z0-9-]+\.tar\.gz"
        if (not re.fullmatch(pattern, pin["name"]) or pin["size"] <= 0 or
                not re.fullmatch("[0-9a-f]{64}", pin["sha256"])):
            raise ValueError(f"Invalid Skia pin for {triple}")
        pins.append(pin)
    return tag, pins


def check_file(path, pin):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_size != pin["size"]:
        raise ValueError(f"Invalid Skia archive: {path}")
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != pin["sha256"]:
            raise ValueError(f"Skia archive checksum mismatch: {path}")


def directory(path, create=False):
    if ".." in path.parts or not path.is_absolute():
        raise ValueError(f"Expected absolute Skia path: {path}")
    for part in [*reversed(path.parents), path]:
        if create and not part.exists():
            part.mkdir(exist_ok=True)
        if not stat.S_ISDIR(part.lstat().st_mode):
            raise ValueError(f"Expected real directory: {part}")
    return path


def stage(cache, destination, targets, chroot=None, receipt=None):
    tag, pins = inputs(targets)
    source = directory(cache / tag)
    for pin in pins:
        check_file(source / pin["name"], pin)
    key = "-".join(pin["sha256"][:16].upper() for pin in pins)
    root = destination / f"{tag}-{key}"
    # The compiler lives inside Debian 10, the script on the WSL host.
    visible = Path("/") / root.relative_to(chroot) if chroot else root
    if any(c in str(visible) for c in "{}\r\n"):
        raise ValueError("Invalid characters in Skia staging path")
    staged = directory(root / tag, create=True)
    for pin in pins:
        dest = staged / pin["name"]
        if not dest.exists() and not dest.is_symlink():
            with tempfile.TemporaryDirectory(dir=staged) as scratch:
                copy = Path(scratch) / pin["name"]
                shutil.copyfile(source / pin["name"], copy)
                check_file(copy, pin)
                copy.rename(dest)
        check_file(dest, pin)
    if receipt:
        with receipt.open("x", encoding="ascii") as record:
            for pin in pins:
                print(f'{pin["sha256"]}  {tag}/{pin["name"]}', file=record)
    # skia-bindings strips file:// and reads that literal path, including spaces.
    return f"file://{visible}/{{tag}}/skia-binaries-{{key}}.tar.gz"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--stage", type=Path, required=True)
    parser.add_argument("--chroot", type=Path)
    parser.add_argument("--receipt", type=Path)
    parser.add_argument("targets", choices=TARGETS, nargs="+")
    args = parser.parse_args()
    try:
        print(stage(args.cache, args.stage, args.targets, args.chroot, args.receipt))
    except (OSError, KeyError, ValueError) as error:
        sys.exit(f"Cannot stage offline Skia: {error}")


if __name__ == "__main__":
    main()
