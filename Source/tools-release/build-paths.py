#!/usr/bin/env python3
"""Keep build-host paths out of release binaries and check the packaged bytes."""
import argparse
import json
import os
from pathlib import Path
import sys
import zipfile

REPO = Path(__file__).resolve().parents[2]
WORK = Path(*REPO.parts[:2])  # the top folder that holds the checkout, caches and tools
SEP = "\x1f"  # Cargo's encoded rustflags preserve spaces in paths.


def mappings(build):
    home = Path.home()
    roots = [
        (home, "/build/home"),
        (Path(os.environ.get("CARGO_HOME") or home / ".cargo"), "/build/cargo"),
        (Path(os.environ.get("RUSTUP_HOME") or home / ".rustup"), "/build/rustup"),
        (REPO, "/build/grinsight"),
        (Path(build), "/build/target"),
    ]
    if os.name == "nt":
        roots.append((WORK, "/build/work"))
    out = {}
    for root, substitute in roots:
        for path in (root.absolute(), root.resolve()):
            if path == path.parent:
                raise ValueError("Refusing to remap an entire volume")
            for spelling in (str(path), path.as_posix()):
                if SEP in spelling or "\n" in spelling:
                    raise ValueError("Invalid build path")
                out[spelling] = substitute
    # rustc uses the last matching prefix. Prefer the most specific root.
    return sorted(out.items(), key=lambda pair: len(pair[0]))


def flags(roots):
    original = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
    options = original.split(SEP) if original else os.environ.get("RUSTFLAGS", "").split()
    return options + [f"--remap-path-prefix={source}={dest}" for source, dest in roots]


def binaries(path):
    if path.suffix.lower() != ".apk":
        yield path.name, path.read_bytes()
        return
    with zipfile.ZipFile(path) as apk:
        native = False
        for item in apk.infolist():
            if item.filename.endswith((".so", ".dex")):
                native |= item.filename.endswith(".so")
                yield Path(item.filename).name, apk.read(item)
        if not native:
            raise ValueError("No native binaries in APK")


def check(paths, roots):
    # Do not print the original paths or the account name, even on failure.
    forbidden = {source for source, _ in roots}
    if os.name == "nt":
        forbidden.update({str(WORK), WORK.as_posix()})
    if sys.platform == "darwin":
        forbidden.add("/Users/runner/")
    needles = {s.encode(enc).lower() for s in forbidden for enc in ("utf-8", "utf-16le")}
    bad = False
    count = 0
    for path in paths:
        for name, data in binaries(path):
            count += 1
            lower = data.lower()
            if not lower or any(needle in lower for needle in needles):
                print(f"{name}: empty binary or local build path", file=sys.stderr)
                bad = True
    print(f"Build path check: {count} binaries")
    return 1 if bad or not count else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("json", "encoded", "check", "msvc"))
    parser.add_argument("build")
    parser.add_argument("files", nargs="*", type=Path)
    args = parser.parse_args()
    roots = mappings(args.build)
    if args.mode == "check":
        return check(args.files, roots)
    if args.mode == "msvc":
        # The C compiler embeds __FILE__ independently of Rust. cl.exe uses
        # the first matching prefix. Quoting preserves spaces in _CL_.
        maps = [f'"/pathmap:{src}={dst}"' for src, dst in reversed(roots) if "\\" in src]
        print(json.dumps(" ".join(["/experimental:deterministic", *maps])))
        return 0
    options = flags(roots)
    print(json.dumps(options) if args.mode == "json" else SEP.join(options))
    return 0


if __name__ == "__main__":
    sys.exit(main())
