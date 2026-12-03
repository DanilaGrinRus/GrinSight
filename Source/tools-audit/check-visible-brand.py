#!/usr/bin/env python3
"""Find retired product names in current first-party source and packaging."""
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RETIRED = re.compile(r"\b(?:grinsight(?:[ -]?(?:light|fly))|grinflysight|grin fly sight)\b", re.I)
TEXT = {".rs", ".toml", ".md", ".txt", ".po", ".slint", ".iss", ".ps1", ".cs",
        ".py", ".sh", ".yml", ".yaml", ".xml", ".html", ".css", ".js", ".json"}
HISTORY = ("Source/docs/", "Source/vendor/", "Source/transport/vendor/", "Source/upstream-844/")
# Two installers of the former product, kept byte for byte: the contract of
# the uninstaller and breakage script 79 read them. They are not shipped.
FIXTURES = {"Source/installer/prior/grinsight-75f96de.iss",
            "Source/installer/prior/grinsight-f79cf84.iss"}
MAINTENANCE = {"Source/tools-audit/check-visible-brand.py",
               "Source/tools-audit/rename-to-grinsight.py", "Source/tools-breakages/mut79.py"}

# These names are on disk or in keyed data from earlier versions.
IDENTITIES = {
    "Source/paycore/guard-os/src/dpapi.rs": {"GrinSight Fly tail guard key v1"},
    "Source/paycore/host/src/profile.rs": {"grinsight-fly-profile"},
    "Source/paycore/host/src/profile_collection.rs": {"grinsight-fly-profile"},
    "Source/paycore/wallet/src/lib.rs": {"GrinSight Fly transport store key v1"},
    "Source/ui/app/src/wallets.rs": {"grinsight-fly-profile"},
    "Source/transport/nostr/src/nostr/contact_book_research.rs": {"GrinSight Fly contact book v1"},
    "Source/transport/nostr/src/nostr/messaging_identity_research.rs": {"GrinSight Fly Nostr identity envelope v1"},
    "Source/transport/nostr/src/nostr/queue_record.rs": {
        "GrinSight Fly wallet entropy to queue root v1", "GrinSight Fly Nostr queue key v1",
        "GrinSight Fly payment operation slot v1", "GrinSight Fly incoming envelope reply slot v1",
    },
}
LEGACY_LINES = {
    "Source/build-linux.sh": ("Conflicts:", "Replaces:", "Obsoletes:", "conflicts=", "replaces="),
    "Source/installer/grinsight.iss": (
        "OverlappingPaths(Path, ExpandConstant(",
        "LegacyDesktopLink = 'GrinSight Light.lnk';",
    ),
    "Source/installer/PortableLauncher.cs": ("return OwnedDataRoot(preferred)",),
    "Source/paycore/host/src/app_layout.rs": (
        "Some(Pair::branded(", "guard_owner: Pair::branded(",
    ),
    "Source/paycore/host/src/inline.rs": ('let old = root.path().join("GrinSightLight");',),
    "Source/paycore/host/src/profile_collection.rs": (
        'let guard_owner = Pair::branded(&state, "grinsight-light",', '"GrinSightLight",',
        'Pair::branded(&share, "grinsight-light",',
        'let owner = Pair::branded(local, "GrinSightLight",',
    ),
    "Source/test-autonomous-portable.ps1": ("$fallback = Join-Path",),
    "Source/tools-audit/check_portable_upgrade.py": ("caches = {",),
}


def current_paths():
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
         "--", "Source", "site", "web"], cwd=ROOT
    ).decode("utf-8").split("\0")
    return sorted(set(path for path in paths if path))


def permitted(path, line, match):
    # the folder of the project on the build machine, with either slash
    if match.group().lower() == "grinflysight" and (r"C:\DHW\GrinFlySight" in line or "C:/DHW/GrinFlySight" in line):
        return True
    if any(identity in line and match.group() in identity for identity in IDENTITIES.get(path, ())):
        return True
    return line.lstrip().startswith(LEGACY_LINES.get(path, ()))


def main():
    found = []
    for path in current_paths():
        file = ROOT / path
        if path.startswith(HISTORY) or path in MAINTENANCE or path in FIXTURES or file.suffix.lower() not in TEXT or not file.is_file():
            continue
        lines = file.read_text(encoding="utf-8-sig", errors="replace").splitlines()
        if path in {"Source/paycore/host/src/app_layout.rs",
                    "Source/paycore/host/src/profile_collection.rs"} and "mod tests {" in lines:
            # The trailing test module contains fixtures for the previous layout.
            lines = lines[:lines.index("mod tests {")]
        for number, line in enumerate(lines, 1):
            for match in RETIRED.finditer(line):
                if not permitted(path, line, match):
                    found.append(f"{path}:{number}: {match.group()}")
    print("\n".join(found) if found else "Visible product names: GrinSight")
    return int(bool(found))


if __name__ == "__main__":
    sys.exit(main())
