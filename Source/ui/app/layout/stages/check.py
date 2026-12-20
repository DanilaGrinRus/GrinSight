"""Cross-check a staged build against Slint's original Rust in the same OUT_DIR."""

import argparse
from pathlib import Path
import re


def from_deps(path):
    """Use the actual Cargo artifact, even if older build directories coexist.

    A Linux build can live under a chroot. Only resolve the suffix relative
    to the artifact's release/debug directory, never the recorded root.
    """
    deps = path.read_text(encoding="utf-8").replace("\\", "/")
    files = re.findall(
        r"/build/(fly-ui-base[-/][0-9a-f]+)/out/(base|controls|forms|panels|screens|sheets|windows)\.rs(?=\s|$)", deps)
    if len({folder for folder, _ in files}) != 1 or {
        name for _, name in files
    } != {"base", "controls", "forms", "panels", "screens", "sheets", "windows"}:
        raise ValueError(f"Missing or mixed Slint stages in {path}")
    return path.parent / "build" / files[0][0] / "out"


def components(source):
    for match in re.finditer(rb"(?m)^ *mod (sc_\w+) \{", source):
        name = match[1]
        end = source.index(b"use " + name + b" :: *", match.end())
        yield name, source[match.start():end].strip().removesuffix(b"pub").strip()


def normalized(source, *, original=False):
    # Compare one module at a time. The formatter changes indentation and
    # line breaks. Keep spaces and escapes in all Slint string literals.
    pieces = re.split(rb'("(?:[^"\\]|\\.)*")', source)
    for i in range(0, len(pieces), 2):
        code = pieces[i]
        if original:
            code = re.sub(rb"\bpub\s*\(\s*super\s*\)", b"pub", code)
        pieces[i] = re.sub(rb"\s+", b"", code)
    return b"".join(pieces)


def check(directory):
    full = (directory / "app.rs").read_bytes()
    original = iter(components(full))
    seen = set()
    for part in ("base", "controls", "forms", "panels", "screens", "sheets"):
        before = len(seen)
        text = (directory / f"{part}.rs").read_bytes()
        for name, code in components(text):
            key, ref = next(original, (None, None))
            if name != key or name in seen:
                raise ValueError(f"Missing, repeated or reordered component near {name!r}")
            if normalized(ref, original=True) != normalized(code):
                raise ValueError(f"Component changed in {part}: {name!r}")
            seen.add(name)
        if before == len(seen):
            raise ValueError(f"Empty stage {part}")
        print(part, len(seen) - before, len(text))
    if next(original, None) is not None:
        raise ValueError("Missing components at end of staged build")

    windows = (directory / "windows.rs").read_bytes()
    tail = full[full.rindex(b"     use sc_"):]
    roots = tail[tail.index(b";\n") + 2:tail.index(b"     pub struct SharedGlobals ")]
    if not roots or roots not in windows:
        raise ValueError("Window implementations changed")
    if not windows.endswith(full[full.rindex(b"pub use slint_generatedApp ::"):]):
        raise ValueError("Window exports changed")
    print("PASS", len(seen), "components, window implementations and exports")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("out_dir", nargs="?", type=Path, help="fly-ui-base build output directory")
    source.add_argument("--dep-info", type=Path, help="Cargo .d file for the final UI")
    args = parser.parse_args()
    check(from_deps(args.dep_info) if args.dep_info else args.out_dir)
