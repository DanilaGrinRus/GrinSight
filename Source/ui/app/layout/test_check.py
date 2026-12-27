"""Small fixtures for the packaging gate. No SDK, Cargo or profile required."""
import contextlib
import io
from pathlib import Path
import tempfile
import unittest

import check

HEAD = "mod slint_generatedApp {\n # ! [allow (unused)] "
RAW = HEAD + """use slint :: x as sp ;
     mod sc_A { pub (super) fn f () { let r#layout_info_7 = _SLINT_TRANSLATED_STRINGS [1usize] ; } }
     use sc_A :: * ;
     mod sc_B { fn g () { let _ = "pub (super) }" ; r#"a"b"# ; '"' ; SLINT_EMBEDDED_RESOURCE_3 } }
     use sc_B :: * ;
     struct App { x : u8 , }
     const _SLINT_TRANSLATED_STRINGS : & [& [Option < & str >]] = & [& [Some ("one") , None] , & [Some ("two") , None]] ;
     static SLINT_EMBEDDED_RESOURCE_3 : & 'static [u8] = :: core :: include_bytes ! ("PATH") ;
}
pub use slint_generatedApp :: { App } ;
"""
A = HEAD + """use fly_ui_base :: * ; static _T_2 : & [Option < & str >] = & [Some ("two") , None] ;
mod sc_A { pub fn f () { let r#layout_info_0 = _T_2 ; } } pub use sc_A :: * ; } pub use self :: y :: * ;"""
B = HEAD + """mod sc_B { fn g () { let _ = "pub (super) }" ; r#"a"b"# ; '"' ; SLINT_RESOURCE_F } }
static SLINT_RESOURCE_F : & 'static [u8] = :: core :: include_bytes ! ("../../../i.png") ; }"""
APP = HEAD + "pub struct App { pub x : u8 , } }"
WINDOWS = HEAD + "pub use fly_ui_window_app :: * ; } pub use slint_generatedApp :: { App } ;"


class LayoutCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.app = Path(tmp.name).resolve() / "with spaces"
        self.parts = self.app / "layout/parts"
        for name, text in (("base", B), ("part-a", A), ("window-app", APP), ("windows", WINDOWS)):
            (self.parts / name).mkdir(parents=True)
            (self.parts / name / "Cargo.toml").touch()
            (self.parts / name / "fluent.rs").write_text(text, encoding="utf-8")
        path = str(self.app / "i.png").replace("\\", "\\\\")
        (self.parts / "slint-fluent.rs").write_text(RAW.replace("PATH", path), encoding="utf-8")

    def run_check(self, used=None):
        with contextlib.redirect_stdout(io.StringIO()):
            check.check(self.parts, "fluent", used)

    def test_same_code(self):
        self.run_check()
        self.run_check({"base", "part-a", "window-app", "windows"})

    def test_detect_changes(self):
        for part, old, new in (
            ("part-a", "fn f", "fn h"), ("part-a", "two", "one"), ("part-a", "mod sc_A", "mod sc_B"),
            ("part-a", "let", "let mut"), ("part-a", "pub fn f () {", "pub fn f () { ; "),
            ("base", "(super) }", "(super)  }"), ("base", "i.png", "j.png"), ("base", 'a"b', 'a"c'),
            ("window-app", "u8", "u16"), ("windows", "{ App }", "{ Other }"), ("base", "unused", "dead_code"),
        ):
            with self.subTest(part=part, change=new):
                path = self.parts / part / "fluent.rs"
                before = path.read_text(encoding="utf-8")
                self.assertIn(old, before)
                path.write_text(before.replace(old, new, 1), encoding="utf-8")
                with self.assertRaises(ValueError):
                    self.run_check()
                path.write_text(before, encoding="utf-8")

    def test_missing_and_foreign_crates(self):
        with self.assertRaises(ValueError):
            self.run_check({"base", "part-a", "windows"})
        (self.parts / "part-a/fluent.rs").unlink()
        with self.assertRaises(ValueError):
            self.run_check()

    def test_cargo_dependency_file(self):
        dep = self.app / "fly-ui.d"
        line = r"C:\a\ b\fly-ui.exe: C:\a\ b\layout\parts\base\fluent.rs C:\a\ b\layout\parts\windows\{}.rs"
        dep.write_text(line.format("fluent"), encoding="utf-8")
        self.assertEqual(check.from_deps(dep), ("fluent", {"base", "windows"}))
        for text in (line.format("material"), "nothing"):
            dep.write_text(text, encoding="utf-8")
            with self.assertRaises(ValueError):
                check.from_deps(dep)


if __name__ == "__main__":
    unittest.main()
