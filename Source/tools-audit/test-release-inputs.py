"""Offline regression checks for the release build inputs."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent


def load(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


vendor = load(HERE / "release-cargo-sources.py")
build = load(HERE.parent / "tools-release/build-record.py")


class ReleaseInputs(unittest.TestCase):
    def test_offline_preparation_uses_the_workspace_that_ships_the_chain(self):
        manifest = vendor.SOURCE / "Cargo.toml"
        workspace = tomllib.loads(manifest.read_text(encoding="utf8"))["workspace"]
        self.assertIn("chain/fly-chain", workspace["members"])
        lock = tomllib.loads((vendor.SOURCE / "Cargo.lock").read_text(encoding="utf8"))
        self.assertIn("fly-chain", {p["name"] for p in lock["package"]})
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / "vendor"
            def run(cmd, *, cwd, env, check):
                self.assertIn("--offline", cmd)
                self.assertIn("--locked", cmd)
                self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
                self.assertEqual(cmd[cmd.index("--manifest-path") + 1], str(manifest))
                self.assertEqual(
                    {cmd[i + 1] for i, arg in enumerate(cmd) if arg == "--sync"},
                    {str(vendor.SOURCE / name / "Cargo.toml")
                     for name in ("tools-board/board-key", "transport/nostr", "ui/app/layout/gen")},
                )
                Path(cmd[-1]).mkdir()
            with patch.object(vendor.subprocess, "run", side_effect=run):
                vendor.prepare(destination, vendor.GROUPS["vendor-crates"], {}, offline=True)
            self.assertTrue(destination.is_dir())

    def test_complete_fingerprint_binds_extra_packages_in_the_transfer(self):
        with tempfile.TemporaryDirectory() as temporary:
            cache = Path(temporary)

            def package(name):
                root = cache / name
                root.mkdir()
                content = name.encode("ascii")
                (root / "README.md").write_bytes(content)
                digest = hashlib.sha256(content).hexdigest()
                registry_checksum = hashlib.sha256(b"fixture archive: " + content).hexdigest()
                (root / ".cargo-checksum.json").write_text(json.dumps({
                    "package": registry_checksum,
                    "files": {"README.md": digest},
                }), encoding="ascii")
                return registry_checksum

            packages = {"first-1.0.0": package("first-1.0.0")}
            original = vendor.verify(cache, packages, complete=True)
            package("additional-1.0.0")
            self.assertEqual(original, vendor.verify(cache, packages))
            self.assertNotEqual(original, vendor.verify(cache, packages, complete=True))

    def test_transferred_set_must_match_the_independent_fingerprint(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "vendor").mkdir()
            with patch.object(vendor, "SOURCE", root), patch.object(vendor, "GROUPS", {"vendor": ()}):
                fingerprint = io.StringIO()
                with patch("sys.argv", ["vendor", "fingerprint"]), redirect_stdout(fingerprint):
                    vendor.main()
                with patch("sys.argv", ["vendor", "verify", "--trusted-fingerprint", fingerprint.getvalue().strip()]), redirect_stdout(io.StringIO()):
                    vendor.main()
                with patch("sys.argv", ["vendor", "verify", "--trusted-fingerprint", "1" * 64]), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as failure:
                        vendor.main()
                self.assertEqual(failure.exception.code, 1)

    def test_release_requires_the_expected_tree_without_source_edits(self):
        revision = "a" * 40
        with patch.object(build, "git", side_effect=[revision.encode("ascii"), b""]):
            self.assertEqual(build.reviewed_tree(revision), revision)
        with patch.object(build, "git", return_value=b"b" * 40):
            with self.assertRaisesRegex(ValueError, "differs from the reviewed one"):
                build.reviewed_tree(revision)
        with patch.object(build, "git", side_effect=[revision.encode("ascii"), b" M Source/example"]):
            with self.assertRaisesRegex(ValueError, "clean Source tree"):
                build.reviewed_tree(revision)

    def test_record_binds_package_name_hash_version_and_target(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "GrinSight-0.4.8-macos-universal.dmg"
            content = b"checked synthetic package"
            path.write_bytes(content)
            tree = "a" * 40
            build.write_record(tree, "0.4.8", "macos-universal", path)
            digest = hashlib.sha256(content).hexdigest()
            record = path.with_name(path.name + ".build.txt")
            self.assertEqual(record.read_text(encoding="ascii").splitlines(), [
                "grinsight-build-v1", tree, "0.4.8", "macos-universal", f"{digest}  {path.name}",
            ])
            with self.assertRaises(FileExistsError):
                build.write_record(tree, "0.4.8", "macos-universal", path)

    def test_record_version_must_match_the_reviewed_wallet(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "ui/app/src/lib.rs"
            source.parent.mkdir(parents=True)
            source.write_text('pub const APP_VERSION: &str = "0.5.1";\n', encoding="utf-8")
            asset = root / "GrinSight-0.5.0-windows-x64-portable.exe"
            asset.write_bytes(b"local build fixture")
            argv = ["build-record", "record", "0.5.0", "windows-x64", str(asset)]
            with patch.object(build, "SOURCE", root), patch.object(build, "reviewed_tree", return_value="a"*40), \
                 patch("sys.argv", argv), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                build.main()
            self.assertFalse(asset.with_name(asset.name + ".build.txt").exists())


if __name__ == "__main__":
    unittest.main()
