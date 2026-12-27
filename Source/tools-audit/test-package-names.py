"""Run the lines of the packagers that name their output, with and without the release variable.

A host built without GRINSIGHT_RELEASE_SOURCE_TREE uses the test board, whose key is public.
Such a package must say so in its file name; a release keeps its published name. Nothing is built.
"""
import os
import re
import shutil
import subprocess
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1]
VARIABLE = "GRINSIGHT_RELEASE_SOURCE_TREE"
MARK = "-testboard"
BASH = shutil.which("bash")
if os.name == "nt":
    # Not the WSL launcher in System32: the lines are fed to the shell that came with Git.
    git = Path(shutil.which("git")).resolve().parent
    BASH = next((str(p) for p in (git.parent / "bin/bash.exe", git.parent / "usr/bin/bash.exe",
                                  git.parents[1] / "usr/bin/bash.exe", git / "bash.exe") if p.is_file()), None)
POWERSHELL = shutil.which("powershell") or shutil.which("pwsh")


def environment(release):
    env = {k: v for k, v in os.environ.items() if k.upper() != VARIABLE}
    if release:
        env[VARIABLE] = "0123456789abcdef0123456789abcdef01234567"
    return env


def lines(script, pattern):
    text = (SOURCE / script).read_text(encoding="utf-8")
    found = [line for line in text.splitlines() if re.match(pattern, line)]
    if not found:
        raise AssertionError(f"{script}: no naming lines")
    return found


def windows_names(script, release):
    naming = lines(script, r"\$(mark|name|baseName|portableName|setupName) = ")
    program = "\n".join([
        "$ErrorActionPreference = 'Stop'",
        f". '{SOURCE / 'package-version.ps1'}'",
        "$version = '9.9.9'",
        "$mark = if (Get-Command Get-GrinSightPackageMark -ErrorAction SilentlyContinue)"
        " { Get-GrinSightPackageMark } else { '' }",
        *naming,
        "foreach ($n in 'name','baseName','portableName','setupName') {"
        " $v = Get-Variable $n -ValueOnly -ErrorAction SilentlyContinue; if ($v) { $v } }",
        "exit 0",
    ])
    run = subprocess.run([POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", "-"], input=program,
                         env=environment(release), capture_output=True, text=True, errors="replace", check=True)
    return run.stdout.split()


def android_names(release, xt=False):
    # The folder is not part of the name; both the signed and the unsigned name are read.
    naming = lines("build-android.ps1", r"\s*(\$mark = |\$apk = Join-Path )")
    program = "\n".join([
        "$ErrorActionPreference = 'Stop'",
        f". '{SOURCE / 'package-version.ps1'}'",
        f"$LocalXT = ${str(xt).lower()}",
        f"$version = '{'XT' if xt else '9.9.9'}'",
        "$label = 'arm64'",
        "$out = [IO.Path]::GetTempPath()",
        *(line + ("; Split-Path $apk -Leaf" if "$apk = " in line else "") for line in naming),
        "exit 0",
    ])
    run = subprocess.run([POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", "-"], input=program,
                         env=environment(release), capture_output=True, text=True, errors="replace", check=True)
    return run.stdout.split()


def shell_names(program, release):
    run = subprocess.run([BASH, "-s"], input=program, env=environment(release),
                         capture_output=True, text=True, errors="replace", check=True)
    return run.stdout.split()


def linux_names(release):
    text = (SOURCE / "build-linux.sh").read_text(encoding="utf-8")
    block = re.search(r"^release_tree=.*?^fi$", text, re.MULTILINE | re.DOTALL)
    if not block:
        raise AssertionError("build-linux.sh: no naming block")
    variants = re.search(r"^for edition in .*?^  TGZ=[^\n]+$", text, re.MULTILINE | re.DOTALL)
    if not variants:
        raise AssertionError("build-linux.sh: no package variants")
    return shell_names("\n".join([
        "set -euo pipefail",
        "VER=9.9.9 DEB_VERSION=9.9.9-1 OUT=out",
        block.group(0), "modern=skia CACHE=compat", variants.group(0),
        'printf "%s\\n" "${DEB#out/}" "$RELEASE_RPM" "$TGZ"',
        "done",
    ]), release)


def macos_names(release, script="build-macos.sh"):
    naming = lines(script, r"(package_mark=|\[\[ .*package_mark=|DMG=)")
    return shell_names("\n".join([
        "set -euo pipefail", "VER=9.9.9 mac_target=macos-arm64 OUT=out", *naming,
        'printf "%s\\n" "${DMG#out/}"',
    ]), release)


class PackageNames(unittest.TestCase):
    def check(self, names, release, expected):
        if release:
            self.assertEqual(names, expected)
        else:
            self.assertEqual(len(names), len(expected))
            for name in names:
                self.assertIn(MARK, name, "a package with the test board is named like a release")
                self.assertNotIn(name, expected)

    @unittest.skipUnless(POWERSHELL, "needs PowerShell")
    def test_windows(self):
        for script, expected in (
                ("run-autonomous-portable.ps1", ["GrinSight-9.9.9-windows-x64-portable"]),
                ("run-onefile.ps1", ["GrinSight-9.9.9-windows-x64-portable"]),
                ("run-installer.ps1", ["GrinSight-9.9.9-windows-x64-setup"]),
                ("build-windows-release.ps1", ["GrinSight-9.9.9-windows-x64-portable.exe",
                                               "GrinSight-9.9.9-windows-x64-setup.exe"])):
            for release in (True, False):
                with self.subTest(script=script, release=release):
                    self.check(windows_names(script, release), release, expected)

    @unittest.skipUnless(POWERSHELL, "needs PowerShell")
    def test_windows_scripts_agree_on_the_name(self):
        # The one-file wrapper is told the mark by the packager: it also wraps published ZIPs.
        call = lines("run-autonomous-portable.ps1", r".*run-onefile\.ps1")
        self.assertEqual(len(call), 1)
        self.assertIn("-Mark $mark", call[0])
        for release in (True, False):
            with self.subTest(release=release):
                portable = windows_names("run-autonomous-portable.ps1", release)[0]
                both = windows_names("build-windows-release.ps1", release)
                self.assertEqual(windows_names("run-onefile.ps1", release), [portable])
                self.assertEqual(both[0], portable + ".exe")
                self.assertEqual(both[1], windows_names("run-installer.ps1", release)[0] + ".exe")

    @unittest.skipUnless(POWERSHELL, "needs PowerShell")
    def test_android(self):
        for release in (True, False):
            with self.subTest(release=release):
                self.check(android_names(release), release, [
                    "GrinSight-9.9.9-android-arm64.apk", "GrinSight-9.9.9-android-arm64-UNSIGNED.apk"])
        self.assertEqual(android_names(False, xt=True)[0], "GrinSight-XT-android-arm64.apk")

    @unittest.skipUnless(BASH, "needs bash")
    def test_linux(self):
        for release in (True, False):
            with self.subTest(release=release):
                self.check(linux_names(release), release, [
                    "GrinSight-9.9.9-linux-amd64.deb", "GrinSight-9.9.9-linux-x86_64.rpm",
                    "GrinSight-9.9.9-linux-x86_64.tar.gz",
                    "GrinSight-9.9.9-linux-compat-amd64.deb",
                    "GrinSight-9.9.9-linux-compat-x86_64.rpm",
                    "GrinSight-9.9.9-linux-compat-x86_64.tar.gz"])

    @unittest.skipUnless(BASH, "needs bash")
    def test_macos(self):
        for script in ("build-macos.sh", "build-macos-swiftui.sh"):
            for release in (True, False):
                with self.subTest(script=script, release=release):
                    self.check(macos_names(release, script), release, ["GrinSight-9.9.9-macos-arm64.dmg"])


if __name__ == "__main__":
    unittest.main()
