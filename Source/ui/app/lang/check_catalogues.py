"""Check the single-line UI catalogues using only Python's standard library."""
import json
import os
import re
import struct
import sys
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
LANGUAGES = ("de", "fr", "zh", "ko", "ja", "tr", "es")
QUOTED = r'"(?:[^"\\]|\\.)*"'
STATIC = re.compile(r"@tr\(\s*(" + QUOTED + ")")
DYNAMIC = re.compile(r"\b(?:tr|note)\(\s*(?:&?\w+\s*,\s*)?(" + QUOTED + r")\s*,\s*(" + QUOTED + ")")
VERBATIM = ("BEGINSLATEPACK", "ENDSLATEPACK.", "apple river stone", "GrinSight",
            "Slatepack", "GRIN", "Nostr", "Tor", "GSHP1", "PIBD", "Mainnet", "grin1",
            "checkpoint.json", "history.proof")


# Test-only code inside a product file: a module under #[cfg(test)] and a
# function under #[test]. Each ends at the closing brace on its own indent.
ATTRIBUTES = r"(?:[ \t]*#\[[^\n]*\][ \t]*\n)*"
VISIBILITY = r"(?:pub(?:\([^)\n]*\))?[ \t]+)?"
BODY = r"[^\n]*\{[ \t]*\n(?:.*\n)*?(?P=indent)\}[ \t]*$"
TEST_CODE = (
    re.compile(r"^[ \t]*#\[cfg\((?:test|all\(test\b[^\n]*)\)\][ \t]*\n" + ATTRIBUTES +
               r"(?P<indent>[ \t]*)" + VISIBILITY + r"mod\b" + BODY, re.M),
    re.compile(r"^(?P<indent>[ \t]*)#\[test\][ \t]*\n" + ATTRIBUTES +
               r"(?P=indent)" + VISIBILITY + r"fn\b" + BODY, re.M),
)


def product_sources():
    """The window's Rust files without the files that hold only tests."""
    return [source for source in sorted((APP / "src").rglob("*.rs"))
            if source.stem != "tests" and not source.stem.endswith("_tests")]


def product_text(source):
    """A source as the product is built from it: without its test-only modules."""
    text = source.read_text(encoding="utf8")
    if source.suffix == ".rs":
        for pattern in TEST_CODE:
            text = pattern.sub("", text)
    return text


def keys(pattern, sources):
    found = set()
    for source in sources:
        for match in pattern.finditer(product_text(source)):
            if pattern is DYNAMIC and not re.search("[А-Яа-яЁё]", match[2]):
                continue
            found.add(json.loads(match[1]))
    return found - {""}


def entries(lang):
    path = APP / "lang" / lang / "LC_MESSAGES" / "fly-ui.po"
    result = {}
    runtime = set()
    for entry in path.read_text(encoding="utf8").split("\n\n"):
        source = re.search(r"^msgid (.+)$", entry, re.M)
        translation = re.search(r"^msgstr (.+)$", entry, re.M)
        if not source or not translation:
            raise ValueError("Malformed PO entry")
        key = json.loads(source[1])
        if not key:
            continue
        if key in result:
            raise ValueError("Duplicate PO key")
        result[key] = json.loads(translation[1])
        if "#. runtime" in entry.splitlines():
            runtime.add(key)
    return result, runtime


# Keep an exact quoted reference anywhere in Source, including host code,
# tests and scripts. The catalogues and their own checker are not references.
SOURCE_TYPES = {".rs", ".swift", ".slint", ".java", ".c", ".h", ".cs", ".py", ".ps1", ".sh",
                ".awk", ".iss", ".json", ".toml", ".xml", ".md", ".txt"}
LITERAL = re.compile(r'\b[bc]?r(?P<hashes>#{0,255})"(?P<raw>.*?)"(?P=hashes)'
                     r'|"(?P<quoted>(?:[^"\\\n]|\\.)*)"', re.S)


def literals(text):
    """Keep raw Rust strings whole, even when they contain double quotes."""
    for match in LITERAL.finditer(text):
        if match["raw"] is not None:
            yield match["raw"]
        elif "\\" not in match["quoted"]:
            yield match["quoted"]
        else:
            try:
                yield json.loads(match[0])
            except json.JSONDecodeError:
                # Script paths and Slint interpolations need not be JSON.
                yield match["quoted"]


def unused_messages():
    """Only prune a key if it is absent from sources and never marked runtime."""
    def fail_scan(error):
        # os.walk otherwise skips unreadable directories, unsafe for --prune.
        raise error

    candidates = set()
    protected = set()
    for lang in ("ru", *LANGUAGES):
        translated, runtime = entries(lang)
        candidates.update(translated)
        protected.update(runtime)
    candidates.difference_update(protected)
    for root, dirs, files in os.walk(APP.parents[1], onerror=fail_scan):
        folder = Path(root)
        dirs[:] = [name for name in dirs if name not in {".git", "target", "vendor-crates", "vendor-sets"}
                   # the generated window code may keep what the sources have dropped
                   and folder / name not in {APP / "lang", APP / "layout" / "parts"}]
        for name in files:
            path = folder / name
            if path.suffix in SOURCE_TYPES:
                candidates.difference_update(literals(path.read_text(encoding="utf8")))
    return candidates


def prune(unused):
    """Removes catalogue entries no source mentions, in every language."""
    for lang in ("ru", *LANGUAGES):
        path = APP / "lang" / lang / "LC_MESSAGES" / "fly-ui.po"
        raw = path.read_bytes().decode("utf8")
        crlf = "\r\n" in raw
        text = raw.replace("\r\n", "\n")
        kept = []
        for entry in text.split("\n\n"):
            source = re.search(r"^msgid (.+)$", entry, re.M)
            if source and json.loads(source[1]) in unused:
                continue
            kept.append(entry)
        text = "\n\n".join(kept)
        path.write_bytes((text.replace("\n", "\r\n") if crlf else text).encode("utf8"))


def font_signs(path):
    """The signs an OpenType font draws, from its Unicode cmap (formats 4 and 12)."""
    data = path.read_bytes()
    signs = set()
    for index in range(struct.unpack(">H", data[4:6])[0]):
        tag, _, start, _ = struct.unpack(">4sIII", data[12 + 16 * index:28 + 16 * index])
        if tag != b"cmap":
            continue
        for table in range(struct.unpack(">H", data[start + 2:start + 4])[0]):
            record = start + 4 + 8 * table
            at = start + struct.unpack(">I", data[record + 4:record + 8])[0]
            kind = struct.unpack(">H", data[at:at + 2])[0]
            if kind == 4:
                count = struct.unpack(">H", data[at + 6:at + 8])[0] // 2
                ends = struct.unpack(f">{count}H", data[at + 14:at + 14 + 2 * count])
                starts = struct.unpack(f">{count}H", data[at + 16 + 2 * count:at + 16 + 4 * count])
                for first, last in zip(starts, ends):
                    signs.update(range(first, min(last, 0xFFFE) + 1))
            elif kind == 12:
                for group in range(struct.unpack(">I", data[at + 12:at + 16])[0]):
                    first, last, _ = struct.unpack(">III", data[at + 16 + 12 * group:at + 28 + 12 * group])
                    signs.update(range(first, last + 1))
    return signs


def font_check(path, languages=("zh", "ja", "ko")):
    """Every East Asian sign of the texts must be in the font that ships with
    the window: a system without such a font would leave a gap in the words."""
    signs = font_signs(path)
    for lang in languages:
        shown = "".join(entries(lang)[0].values())
        # emoji come from the system's own font
        lost = sorted({c for c in shown if 0x2E80 <= ord(c) <= 0xFFFF and ord(c) not in signs})
        if lost:
            print(lang, "not in the font, run fonts/prepare_cjk.py:", ascii("".join(lost)), file=sys.stderr)
            raise SystemExit(1)


def catalogue_check(static_keys, dynamic_keys, *, write):
    # Explicit translation calls always win, even in code whose surrounding
    # quotes a generic literal scanner cannot parse.
    unused = unused_messages() - static_keys - dynamic_keys
    if unused and write:
        prune(unused)
        print(f"pruned {len(unused)} unused messages")
        unused = set()
    reference = None
    # English is the source. Russian uses a PO only for Slint and keeps its
    # runtime text next to the English text in Rust.
    for lang in ("ru", *LANGUAGES):
        translated, runtime = entries(lang)
        errors = []
        for missing in static_keys - translated.keys():
            errors.append(("missing static", missing))
        if lang != "ru":
            for missing in dynamic_keys - runtime:
                errors.append(("missing runtime", missing))
            if reference is not None and translated.keys() != reference:
                errors.append(("inconsistent catalogue keys", lang))
            reference = translated.keys()
        for key, value in translated.items():
            if not value.strip() or key.count("{}") != value.count("{}"):
                errors.append(("empty or broken format", key))
            if any(marker in value for marker in ("▁", "<unk>", "\ufffd")):
                errors.append(("invalid spelling", key))
            if any(term in key and term not in value for term in VERBATIM):
                errors.append(("lost literal", key))
        for key in sorted(unused & translated.keys()):
            errors.append(("unused", key))
        if errors:
            for issue, source in errors:
                print(lang, issue, ascii(source), file=sys.stderr)
            raise SystemExit(1)
        print(f"{lang}: {len(translated)} messages, {len(runtime)} runtime entries, "
              f"all {len(static_keys)} Slint literals present")


def main():
    static_keys = keys(STATIC, (APP / "ui").glob("*.slint"))
    dynamic_keys = keys(DYNAMIC, product_sources())
    catalogue_check(static_keys, dynamic_keys, write="--prune" in sys.argv)
    font_check(APP / "fonts" / "WalletCJK.otf")


if __name__ == "__main__":
    main()
