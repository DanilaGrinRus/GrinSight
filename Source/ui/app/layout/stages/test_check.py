"""Small fixtures for the packaging gate. No SDK, Cargo or profile required."""

import contextlib
import io
from pathlib import Path
import tempfile
import unittest

import check


def component(name):
    return (f'     mod sc_{name} {{ pub (super) fn label() {{ let _ = "pub (super) name"; }} }}\n'
            f'     use sc_{name} :: * ;\n')


class LayoutCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name) / "with spaces"
        self.dep = root / "libfly_ui.d"
        self.out = root / "build/fly-ui-base-a31f/out"
        self.out.mkdir(parents=True)
        self.parts = ("base", "controls", "forms", "panels", "screens", "sheets", "windows")
        win = "     fn root() {}\n"
        export = "pub use slint_generatedApp :: { App };"
        original = "".join(component(i) for i in range(len(self.parts) - 1))
        (self.out / "app.rs").write_bytes(
            (original + win + "     pub struct SharedGlobals {}\n" + export).encode())
        (self.out / "windows.rs").write_bytes((win + export).encode())
        for i, name in enumerate(self.parts[:-1]):
            data = component(i).replace("pub (super) fn", "pub fn").replace("     use sc_", "pub use sc_")
            (self.out / f"{name}.rs").write_bytes(data.encode())

    def test_same_components_and_windows(self):
        with contextlib.redirect_stdout(io.StringIO()):
            check.check(self.out)

    def test_detect_changes(self):
        for part, old, new in [
            ("windows", "root", "other"), ("windows", "App", "Other"),
            ("base", "name", "changed"), ("sheets", "sc_5", "sc_0"),
            ("panels", "mod sc_", "mod gone_"),
            ("base", "pub fn", "pub \n (super) fn"),
        ]:
            with self.subTest(part=part, change=old), contextlib.redirect_stdout(io.StringIO()):
                path = self.out / f"{part}.rs"
                data = path.read_bytes()
                path.write_bytes(data.replace(old.encode(), new.encode()))
                with self.assertRaises(ValueError):
                    check.check(self.out)
                path.write_bytes(data)

    def test_nested_cargo_fingerprints(self):
        paths = [f"/tmp/build/fly-ui-base/591bfcdc7a9386bb/out/{part}.rs" for part in self.parts]
        text = "lib: " + " ".join(paths)
        self.dep.write_text(text, encoding="utf-8")
        self.assertEqual(check.from_deps(self.dep),
                         self.dep.parent / "build/fly-ui-base/591bfcdc7a9386bb/out")
        self.dep.write_text(text.replace("base/591b", "base-591b", 1), encoding="utf-8")
        with self.assertRaises(ValueError):
            check.from_deps(self.dep)

    def test_resolve_exact_cargo_output(self):
        for prefix in ("/chroot/with\\ spaces", "C:\\build\\with\\ spaces"):
            with self.subTest(prefix=prefix):
                paths = [f"{prefix}/build/fly-ui-base-a31f/out/{part}.rs" for part in self.parts]
                text = "lib: " + " ".join(paths)
                if prefix.startswith("C:"):
                    text = text.replace("/", "\\")
                self.dep.write_text(text, encoding="utf-8")
                self.assertEqual(check.from_deps(self.dep), self.out)
                for bad in ("lib: app.rs", text.replace("panels.rs", "other.rs"),
                            text.replace("a31f", "ff20", 1)):
                    self.dep.write_text(bad, encoding="utf-8")
                    with self.assertRaises(ValueError):
                        check.from_deps(self.dep)


if __name__ == "__main__":
    unittest.main()
