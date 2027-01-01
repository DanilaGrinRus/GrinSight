"""Exercise the same calculators used by the packagers, including the transition from v0.4.7A."""
import json
import os
import re
import shutil
import subprocess
import unittest
from pathlib import Path

TOOL = Path(__file__).resolve().parents[1] / "package-version.awk"
AWK = shutil.which("awk")
if not AWK and os.name == "nt":
    AWK = str(Path(shutil.which("git")).resolve().parents[1] / "usr/bin/awk.exe")


def version(tag):
    r = subprocess.run([AWK, "-f", str(TOOL)], input=f'pub const APP_VERSION: &str = "{tag}";\n',
                       capture_output=True, text=True, check=False)
    if r.returncode:
        raise ValueError("Invalid package version")
    return json.loads(r.stdout)


def parts(value):
    return tuple(map(int, value.split(".")))


class PackageVersions(unittest.TestCase):
    def test_published_floor_and_next_release(self):
        v = version("0.4.8")
        self.assertEqual((v["android"], v["bundle"], v["windows"], v["deb"]),
                         (408, "1.4.8", "0.4.8.0", "0.4.8-1"))
        self.assertGreater(v["android"], 407)
        self.assertGreater(parts(v["bundle"]), (0, 4, 7))
        self.assertGreater(parts(v["windows"]), (0, 4, 7, 0))
        for tag in ("0.4.7A", "0.4.7Z", "0.4.08", "0.4.8-beta", "0.4.8AA", "0.100.0"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                version(tag)

    def test_android_upgrade_from_test_build_and_published_release(self):
        self.assertEqual(version("0.5.3A")["android"], 2974)
        self.assertEqual(version("0.5.3B")["android"], 2994)
        self.assertLess(version("0.5.3B")["android"], version("0.5.3C")["android"])
        self.assertLess(version("0.5.3Z")["android"], version("0.5.4")["android"])

    def test_wallet_and_chain_report_the_same_version(self):
        def constant(path, name):
            text = (TOOL.parent / path).read_text(encoding="utf-8")
            values = re.findall(rf'^pub const {name}: &str = "([^"]+)";$', text, re.MULTILINE)
            self.assertEqual(len(values), 1, path)
            return values[0]

        display = constant("ui/app/src/lib.rs", "APP_VERSION")
        self.assertEqual(constant("chain/fly-chain/src/lib.rs", "GRINSIGHT_VERSION"), display)
        self.assertEqual(version(display)["display"], display)

    def test_054a_upgrades_standard_054_on_all_platforms(self):
        old, new = version("0.5.4"), version("0.5.4A")
        self.assertEqual((old["android"], new["android"]), (3019, 3020))
        for key in ("bundle", "windows"):
            self.assertLess(parts(old[key]), parts(new[key]))
        self.assertEqual(new["deb"], "0.5.4-2")
        self.assertEqual(old["numeric"], new["numeric"])
        self.assertLess(old["revision"], new["revision"])

    def test_each_successor_is_installable_over_every_letter_revision(self):
        tags = (["0.4.8"] + ["0.4.8" + chr(n) for n in range(ord("A"), ord("Z") + 1)]
                + ["0.4.9", "0.4.99Z", "0.5.0", "0.5.4A", "0.5.5", "0.5.6", "0.6.1", "0.6.2", "0.6.3", "0.6.4", "0.6.5", "0.6.5T", "0.6.6", "0.6.7", "0.6.8", "0.6.9",
                   "0.99.99Z", "1.0.0", "99.99.99Z"])
        for older, newer in zip(tags, tags[1:]):
            a, b = version(older), version(newer)
            self.assertLess(a["android"], b["android"])
            self.assertLess(parts(a["bundle"]), parts(b["bundle"]))
            self.assertLess(parts(a["windows"]), parts(b["windows"]))
            self.assertLess((parts(a["numeric"]), a["revision"]), (parts(b["numeric"]), b["revision"]))
        ceiling = version(tags[-1])
        self.assertLessEqual(ceiling["android"], 2_100_000_000)
        self.assertLessEqual(parts(ceiling["bundle"]), (9999, 99, 99))

    @unittest.skipUnless(shutil.which("dpkg") and shutil.which("rpm"), "requires both package managers")
    def test_native_linux_order_from_published_metadata(self):
        subprocess.run(["sh", str(Path(__file__).with_name("test-linux-package-order.sh"))], check=True)


if __name__ == "__main__":
    unittest.main(verbosity=2)

