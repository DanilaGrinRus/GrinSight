"""Check what keeps the wallet's data on the phone: the rules against copying it to another
device and the flag that asks the keyboard not to learn what is typed. Nothing is built.
"""
import re
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1]
ANDROID = "{http://schemas.android.com/apk/res/android}"
DOMAINS = {"root", "file", "database", "sharedpref", "external",
           "device_root", "device_file", "device_database", "device_sharedpref"}
BACKEND = "i-slint-backend-android-activity"


class AndroidPrivacy(unittest.TestCase):
    def test_nothing_is_copied_to_another_device(self):
        script = (SOURCE / "build-android.ps1").read_text(encoding="utf-8")
        text = re.search(r"@'\n(<\?xml .*?</manifest>)\n'@", script, re.DOTALL)
        self.assertIsNotNone(text, "no manifest in build-android.ps1")
        application = ET.fromstring(text[1].encode("utf-8")).find("application")
        self.assertEqual(application.get(ANDROID + "allowBackup"), "false")
        self.assertEqual(application.get(ANDROID + "dataExtractionRules"), "@xml/data_extraction_rules")
        rules = ET.parse(SOURCE / "android/res/xml/data_extraction_rules.xml").getroot()
        self.assertEqual(rules.tag, "data-extraction-rules")
        self.assertEqual({channel.tag for channel in rules}, {"cloud-backup", "device-transfer"})
        for channel in rules:
            with self.subTest(channel=channel.tag):
                self.assertEqual({rule.tag for rule in channel}, {"exclude"})
                self.assertEqual({rule.get("path") for rule in channel}, {"."})
                self.assertEqual({rule.get("domain") for rule in channel}, DOMAINS)

    def test_the_keyboard_is_asked_not_to_learn(self):
        path = f"ui/patched/{BACKEND}"
        java = (SOURCE / path / "java/SlintAndroidJavaHelper.java").read_text(encoding="utf-8")
        options = re.findall(r"imeOptions\s*=[^;]*;", java)
        self.assertEqual(len(options), 1)
        self.assertIn("EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING", options[0])
        # the build takes this copy, not the published crate
        with (SOURCE / "Cargo.toml").open("rb") as manifest:
            self.assertEqual(tomllib.load(manifest)["patch"]["crates-io"][BACKEND], {"path": path})
        with (SOURCE / "Cargo.lock").open("rb") as lock:
            locked = [p for p in tomllib.load(lock)["package"] if p["name"] == BACKEND]
        with (SOURCE / path / "Cargo.toml").open("rb") as manifest:
            version = tomllib.load(manifest)["package"]["version"]
        self.assertEqual([(p["version"], p.get("source")) for p in locked], [(version, None)])


if __name__ == "__main__":
    unittest.main()
