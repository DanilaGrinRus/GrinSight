"""Offline staging, including path translation for the Debian 10 builder."""
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SOURCE = Path(__file__).resolve().parents[1]


def load(name):
    spec = importlib.util.spec_from_file_location(name, SOURCE / "tools-release" / (name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


skia = load("stage-skia")
prepare = load("prepare-macos")
LINUX, ARM, INTEL = skia.TARGETS


class LinuxLauncher(unittest.TestCase):
    def test_installed_self_check_has_no_layout_argument(self):
        script = (SOURCE / "dist-files/grinsight-wallet.sh").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as root:
            prefix = Path(root).resolve() / "usr"
            launcher = prefix / "bin/grinsight-wallet"
            program = prefix / "lib/grinsight-wallet/grinsight"
            launcher.parent.mkdir(parents=True)
            program.parent.mkdir(parents=True)
            launcher.write_text(script.replace(" = /usr ", f' = "{prefix}" '), encoding="utf-8")
            program.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n', encoding="utf-8")
            program.chmod(0o755)

            def args(*flags):
                return subprocess.check_output(["sh", str(launcher), *flags], text=True).splitlines()

            self.assertEqual(args("--check-install"), ["--check-install"])
            self.assertEqual(args(), ["--installed-layout"])
            self.assertEqual(args("--other", "two words"), ["--installed-layout", "--other", "two words"])


class OfflineSkia(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.cache = self.root / "cache"
        self.stage = self.root / "chroot/root/grinsight cargo/skia"
        self.tag, self.pins = skia.inputs(skia.TARGETS)
        self.inputs = {}
        for triple, pin in zip(skia.TARGETS, self.pins):
            archive = self.cache / self.tag / pin["name"]
            archive.parent.mkdir(parents=True, exist_ok=True)
            data = triple.encode("ascii")
            archive.write_bytes(data)
            pin.update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
            self.inputs[triple] = archive
        manifest = self.root / "skia-pins.json"
        manifest.write_text(json.dumps({"tag": self.tag, "archives": dict(zip(skia.TARGETS, self.pins))}))
        self.enterContext(patch.object(skia, "PINS", manifest))

    def test_chroot_uses_the_literal_local_file_template(self):
        url = skia.stage(self.cache, self.stage, [LINUX], self.root / "chroot")
        self.assertTrue(url.startswith("file:///root/grinsight cargo/skia/"))
        self.assertTrue(url.endswith("/{tag}/skia-binaries-{key}.tar.gz"))
        path = Path(url.removeprefix("file://")).parent.parent
        staged = self.root / "chroot" / path.relative_to("/") / self.tag / self.inputs[LINUX].name
        self.assertEqual(staged.read_bytes(), LINUX.encode())
        with self.assertRaises(ValueError):
            skia.stage(self.cache, self.stage, [LINUX], self.root / "other")

    def test_mac_receipt_records_only_built_architectures(self):
        for targets in ([ARM], [ARM, INTEL]):
            record = self.root / f"inputs-{len(targets)}"
            url = skia.stage(self.cache, self.stage, targets, receipt=record)
            self.assertEqual(url, skia.stage(self.cache, self.stage, targets))
            self.assertEqual(record.read_text().splitlines(), [
                f'{hashlib.sha256(t.encode()).hexdigest()}  {self.tag}/{self.inputs[t].name}' for t in targets
            ])

    def test_bad_input_stops_cache_reuse(self):
        skia.stage(self.cache, self.stage, [ARM])
        self.inputs[ARM].write_bytes(b"x" * len(ARM))
        with self.assertRaisesRegex(ValueError, "checksum"):
            skia.stage(self.cache, self.stage, [ARM])
        self.inputs[ARM].unlink()
        with self.assertRaises(FileNotFoundError):
            skia.stage(self.cache, self.stage, [ARM])

    def test_changed_or_linked_stage_is_rejected(self):
        skia.stage(self.cache, self.stage, [LINUX])
        staged, = self.stage.rglob("*.tar.gz")
        staged.write_bytes(b"x" * len(LINUX))
        with self.assertRaisesRegex(ValueError, "checksum"):
            skia.stage(self.cache, self.stage, [LINUX])
        staged.unlink()
        staged.symlink_to(self.inputs[LINUX])
        with self.assertRaises(ValueError):
            skia.stage(self.cache, self.stage, [LINUX])
        with self.assertRaises(ValueError):
            skia.stage(self.cache, self.stage, ["unknown"])

    def test_prepare_uses_selected_mac_archives_only(self):
        for version, processor, archs in (("macos-arm64", "", ["aarch64"]), ("macos-arm64", "x86_64", ["x86_64"]),
                                          ("macos-universal", "", ["aarch64", "x86_64"])):
            with (patch.object(subprocess, "check_output", return_value=version), patch.object(prepare, "fetch") as fetch,
                  patch.dict(prepare.os.environ, {"GRINSIGHT_MAC_ARCH": processor})):
                prepare.main()
            self.assertEqual(fetch.call_count, 2 * len(archs))
            for arch, sk, tor in zip(archs, fetch.call_args_list[::2], fetch.call_args_list[1::2]):
                self.assertIn(arch + "-apple-darwin", sk.args[2])
                self.assertIn("macos-" + arch, tor.args[2])


if __name__ == "__main__":
    unittest.main()
