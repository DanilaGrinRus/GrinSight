"""Check the single-line UI catalogues using only Python's standard library."""
import json
import re
import sys
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
LANGUAGES = ("de", "fr", "zh", "ko", "ja")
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


def sources_text():
    """The window's product sources as one text, to look a message up in. Tests do not keep a message alive."""
    return "\n".join(product_text(source)
                     for source in [*(APP / "ui").glob("*.slint"), *product_sources()])


def mentioned(key, text):
    """A message is used while its text stands in a source, as written there."""
    return json.dumps(key, ensure_ascii=False)[1:-1] in text or key in text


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


def main():
    static_keys = keys(STATIC, (APP / "ui").glob("*.slint"))
    dynamic_keys = keys(DYNAMIC, product_sources())
    # 0.5.2: a message no source mentions any more is dead; --prune drops it
    text = sources_text()
    # The same source literal occurs in up to six catalogues. Search the
    # full source tree once per distinct key, including keys unique to ru.
    catalogue_keys = {key for lang in ("ru", *LANGUAGES) for key in entries(lang)[0]}
    unused = {key for key in catalogue_keys if not mentioned(key, text)}
    if unused and "--prune" in sys.argv:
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


if __name__ == "__main__":
    main()
