"""Report Cargo feature differences before sharing a build. Never compile or fetch."""
import argparse
from collections import defaultdict
from pathlib import Path
import subprocess

SOURCE = Path(__file__).resolve().parents[1]
PROGRAMS = {
    "host": "paycore/host", "chain": "chain/fly-chain", "onion": "onion",
    "mail": "transport/mailbox-nostr", "board": "transport/board-nostr",
    "exchange": "transport/exchange-orkoswap", "ui": "ui/app",
}


def scan(args, name):
    cmd = ["cargo", "tree", "--offline", "--locked", "--target", args.target,
           "--edges", "normal,build", "--prefix", "none", "--format", "{p}|{f}"]
    if name == "host":
        cmd += ["--features", "release-package,exchange-orkoswap"]
    if args.config:
        cmd += ["--config", str(args.config.resolve())]
    rows = subprocess.check_output(cmd, cwd=SOURCE / PROGRAMS[name], text=True, encoding="utf8")
    result = defaultdict(set)
    for row in rows.splitlines():
        package, sep, features = row.removesuffix(" (*)").partition("|")
        if sep:
            result[package].add(features)
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--target", required=True)
    p.add_argument("--config", type=Path)
    args = p.parse_args()
    graphs = {name: scan(args, name) for name in PROGRAMS}
    for name, packages in graphs.items():
        print(f"{name}: {len(packages)} packages")
    for i, (name, left) in enumerate(graphs.items()):
        for other, right in list(graphs.items())[i + 1:]:
            shared = left.keys() & right.keys()
            diff = sorted(k for k in shared if left[k] != right[k])
            print(f"{name}/{other}: {len(shared)} shared, {len(diff)} different features",
                  ", ".join(k.split()[0] for k in diff))


if __name__ == "__main__":
    main()
