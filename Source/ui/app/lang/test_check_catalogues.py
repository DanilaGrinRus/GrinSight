"""Regression tests for safe catalogue pruning on a small, isolated Source tree."""
import contextlib
import io
import json
import struct
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_catalogues as check


class CatalogueTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.source = Path(temporary.name) / "Source"
        self.app = self.source / "ui/app"
        settings = patch.multiple(check, APP=self.app, LANGUAGES=("de",))
        settings.start()
        self.addCleanup(settings.stop)

    def write(self, relative, text):
        path = self.source / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf8")

    def catalogues(self, keys, runtime=()):
        for lang in ("ru", "de"):
            entries = ['msgid ""\nmsgstr ""']
            for key in keys:
                marker = "#. runtime\n" if lang == "de" and key in runtime else ""
                quoted = json.dumps(key, ensure_ascii=False)
                entries.append(f'{marker}msgid {quoted}\nmsgstr {quoted}')
            self.write(f"ui/app/lang/{lang}/LC_MESSAGES/fly-ui.po", "\n\n".join(entries))

    def test_exact_only_including_english_plural_forms(self):
        self.catalogues(["Card", "Cards", "All cards", "Item", "One item", "{} items", "Send"])
        self.write("ui/app/ui/page.slint", '@tr("One item" | "{} items" % count); @tr("All cards");')
        self.write("ui/app/src/page.rs", 'let label = "Cards"; // Send')
        self.assertEqual(check.unused_messages(), {"Card", "Item", "Send"})

    def test_quoted_text_stays_whole(self):
        self.catalogues(['Use "A" and "B"', 'From "A" to "B"', 'See "C"', "A", "B", "C", "Note\n2"])
        self.write("ui/app/ui/page.slint", r'@tr("Use \"A\" and \"B\"");')
        self.write("ui/app/src/page.rs", r'let a = "From \"A\" to \"B\""; let b = r#"See "C""#; let c = "Note\n2";')
        self.assertEqual(check.unused_messages(), {"A", "B", "C"})

    def test_test_and_external_references_are_kept(self):
        self.catalogues(["Manual", "Inline", "Host", "Script", "Generated", "Checker"])
        self.write("ui/app/src/manual_tests.rs", 'assert_eq!(value, "Manual");')
        self.write("ui/app/src/lib.rs", '#[cfg(test)]\nmod tests {\n    let label = "Inline";\n}')
        self.write("paycore/host/src/lib.rs", 'let label = "Host";')
        self.write("tools-audit/check.py", 'print("Script")')
        self.write("paycore/target/out.rs", 'let label = "Generated";')
        self.write("ui/app/lang/test_check_catalogues.py", 'label = "Checker"')
        self.assertEqual(check.unused_messages(), {"Generated", "Checker"})
        self.assertNotIn("Inline", check.product_text(self.app / "src/lib.rs"))

    def test_local_cargo_cache_does_not_change_the_result(self):
        self.catalogues(["Dependency only", "Local patch"])
        self.write("vendor-crates/lib/test.rs", '"Dependency only"')
        self.write("transport/vendor-sets/lib/test.rs", '"Dependency only"')
        self.write("vendor/patched/lib.rs", '"Local patch"')
        self.assertEqual(check.unused_messages(), {"Dependency only"})

    def test_strict_audit_is_read_only_and_pruning_preserves_explicit_keys(self):
        self.catalogues(["Card", "Cards", "Static", "Dynamic"], runtime={"Dynamic"})
        self.write("ui/app/ui/page.slint", '@tr("Cards");')
        err = io.StringIO()
        with contextlib.redirect_stderr(err), self.assertRaises(SystemExit):
            check.catalogue_check({"Cards", "Static"}, {"Dynamic"}, write=False)
        self.assertIn("unused 'Card'", err.getvalue())
        self.assertIn("Card", check.entries("ru")[0])
        with contextlib.redirect_stdout(io.StringIO()):
            check.catalogue_check({"Cards", "Static"}, {"Dynamic"}, write=True)
        self.assertEqual(set(check.entries("ru")[0]), {"Cards", "Static", "Dynamic"})
        self.assertEqual(set(check.entries("de")[0]), {"Cards", "Static", "Dynamic"})

    def test_runtime_in_one_language_protects_every_catalogue(self):
        self.catalogues(["Runtime", "Obsolete"], runtime={"Runtime"})
        unused = check.unused_messages()
        self.assertEqual(unused, {"Obsolete"})
        check.prune(unused)
        self.assertEqual(check.entries("ru"), ({"Runtime": "Runtime"}, set()))
        self.assertEqual(check.entries("de"), ({"Runtime": "Runtime"}, {"Runtime"}))


    def test_a_sign_the_font_lacks_is_told(self):
        def table(*groups):
            body = struct.pack(">HHIII", 12, 0, 16 + 12 * len(groups), 0, len(groups))
            body += b"".join(struct.pack(">III", first, last, 1) for first, last in groups)
            cmap = struct.pack(">HHHHI", 0, 1, 3, 10, 12) + body
            return b"OTTO" + struct.pack(">HHHH", 1, 0, 0, 0) + struct.pack(">4sIII", b"cmap", 0, 28, len(cmap)) + cmap
        font = self.app / "fonts/test.otf"
        font.parent.mkdir(parents=True, exist_ok=True)
        self.catalogues(["\u77ff\u6c60"])
        font.write_bytes(table((0x77FF, 0x77FF), (0x6C60, 0x6C61)))
        self.assertEqual(check.font_signs(font), {0x77FF, 0x6C60, 0x6C61})
        check.font_check(font, ("de",))
        font.write_bytes(table((0x6C60, 0x6C61)))
        err = io.StringIO()
        with contextlib.redirect_stderr(err), self.assertRaises(SystemExit):
            check.font_check(font, ("de",))
        self.assertIn("77ff", err.getvalue())

if __name__ == "__main__":
    unittest.main()
