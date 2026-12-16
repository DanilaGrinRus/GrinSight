"""Check the tracked vendor trees and every Cargo.lock, including test tools."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[2]
PINS = Path(__file__).with_name("dependency-inputs.json")


def git(*args, data=None):
    return subprocess.check_output(["git", *args], input=data, cwd=ROOT)


def inventory():
    # Read the indexed bytes. A checkout may have converted text to CRLF.
    records = git("ls-files", "--stage", "-z", "--", "Source").split(b"\0")
    paths = []
    for record in filter(None, records):
        meta, filename = record.split(b"\t", 1)
        path = filename.decode("utf8")
        if not (path.endswith("/Cargo.lock") or "/vendor/" in path):
            continue
        mode, oid, stage = meta.split()
        if mode not in (b"100644", b"100755") or stage != b"0":
            raise ValueError(f"Not a regular, resolved file: {path}")
        paths.append((path, mode, oid))
    git("diff", "--exit-code", "--quiet", "--", "Source/**/Cargo.lock", "Source/vendor", "Source/**/vendor/**")
    payload = git("cat-file", "--batch", data=b"".join(oid + b"\n" for _, _, oid in paths))
    pos = 0
    locks, vendors, checksums = {}, {}, {}
    for path, mode, oid in paths:
        end = payload.index(b"\n", pos)
        key, kind, size = payload[pos:end].split()
        pos = end + 1
        body = payload[pos:pos + int(size)]
        pos += len(body) + 1
        if key != oid or kind != b"blob" or len(body) != int(size):
            raise ValueError(f"Missing blob: {path}")
        digest = hashlib.sha256(body).hexdigest()
        if "/vendor/" in path:
            group = path.split("/vendor/", 1)[0] + "/vendor"
            vendors.setdefault(group, hashlib.sha256()).update(
                mode + b" " + digest.encode() + b" " + path.encode() + b"\0"
            )
        if path.endswith("/Cargo.lock"):
            locks[path] = digest
            for entry in tomllib.loads(body.decode("utf8"))["package"]:
                source = entry.get("source")
                if source is None:
                    continue
                identity = (source, entry["name"], entry["version"])
                checksum = entry.get("checksum", "")
                if not re.fullmatch("[0-9a-f]{64}", checksum):
                    raise ValueError(f"Missing checksum: {path}, {identity}")
                if checksums.setdefault(identity, checksum) != checksum:
                    raise ValueError(f"Conflicting checksums: {path}, {identity}")
    if not locks or not {"Source/vendor", "Source/transport/vendor"} <= vendors.keys():
        raise ValueError("Incomplete checkout")
    return {**locks, **{k: v.hexdigest() for k, v in vendors.items()}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="refresh after reviewing staged changes")
    args = parser.parse_args()
    actual = inventory()
    if args.write:
        PINS.write_text(json.dumps(actual, indent=2, sort_keys=True) + "\n", encoding="ascii", newline="\n")
    expected = json.loads(PINS.read_text(encoding="ascii"))
    changed = [k for k in actual.keys() | expected.keys() if actual.get(k) != expected.get(k)]
    if changed:
        raise SystemExit("Review changed dependencies: " + ", ".join(sorted(changed)))
    print("Checked", sum(k.endswith("/Cargo.lock") for k in actual), "lockfiles and",
          sum(k.endswith("/vendor") for k in actual), "vendored source trees")


if __name__ == "__main__":
    main()
