"""Exit contract for the existing RustSec report, using a synthetic fixture only."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class Gate(unittest.TestCase):
    def test_only_explicitly_accepted_versions_are_exempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "crates").mkdir()
            (root / "crates" / "demo.md").write_text(
                '```toml\n[advisory]\nid="RUSTSEC-2000-0001"\npackage="demo"\n'
                '[versions]\npatched=[">= 2.0.0"]\n```\n# Synthetic test\n',
                encoding="utf-8",
            )
            lock = "Source/test/Cargo.lock"
            package = dict(name="demo", version="1.0.0", source="registry+https://github.com/rust-lang/crates.io-index", locks=[lock])

            def run(*args):
                (root / "input.json").write_text(json.dumps(dict(locks=[lock], packages=[package])))
                result = subprocess.run(
                    [sys.executable, str(Path(__file__).with_name("rustsec_check.py").resolve()),
                     ".", "input.json", *args], cwd=root, capture_output=True,
                )
                self.assertNotIn(b"Traceback", result.stderr)
                return result.returncode

            self.assertEqual(run(), 1)
            self.assertEqual(len(json.loads((root / "hits.json").read_text(encoding="utf-8"))), 1)
            lock = "Source/Cargo.lock"
            package["locks"] = [lock]
            self.assertEqual(run(), 1)
            self.assertEqual(json.loads((root / "hits.json").read_text(encoding="utf-8"))[0]["package"]["locks"], [lock])
            accepted = dict(id="RUSTSEC-2000-0001", package="demo", version="1.0.0",
                            source=package["source"], reason="Synthetic fixture")
            (root / "accepted.json").write_text(json.dumps([accepted]))
            self.assertEqual(run("accepted.json"), 0)
            package["source"] = "registry+https://other.invalid"
            self.assertEqual(run("accepted.json"), 1)
            package.update(version="1.0.1", source=accepted["source"])
            self.assertEqual(run("accepted.json"), 1)
            package["version"] = "2.0.0"
            self.assertEqual(run(), 0)
            (root / "accepted.json").write_text("[{}]")
            self.assertEqual(run("accepted.json"), 2)


if __name__ == "__main__":
    unittest.main()
