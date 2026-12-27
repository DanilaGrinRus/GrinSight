"""The words of the SwiftUI window, out of the one source both windows share.

English is the key. The translations come from the `.po` catalogues of the
Slint window and, for Russian, from the text that stands next to the English in
its Rust code. Only what neither of them has yet lies in `strings/apple.json`.

  strings.py check                 every key is there, whole, in nine languages
  strings.py build <file>          the same, and writes a String Catalog
  strings.py missing               prints the keys without a translation

Python's standard library only; it runs on Windows too.
"""
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
UI = HERE.parent / "ui" / "app"
OWN = HERE / "strings" / "apple.json"
LANGUAGES = ("ru", "de", "fr", "zh", "ko", "ja", "tr", "es")
# The names Apple's tools know the languages by.
APPLE = {"zh": "zh-Hans"}
QUOTED = r'"(?:[^"\\]|\\.)*"'
CALL = re.compile(r"\bL\(\s*(" + QUOTED + r")")
ANY_CALL = re.compile(r"(?<!func )\bL\(")
DYNAMIC = re.compile(r"\b(?:tr|note)\(\s*(?:&?\w+\s*,\s*)?(" + QUOTED + r")\s*,\s*(" + QUOTED + ")")
# Words that stay as they are in every language.
VERBATIM = ("GrinSight", "Slatepack", "GRIN", "Nostr", "Tor", "Testnet", "Mainnet", "grin1", "npub1", "OrkoSwap", "GlauxMail", "WebTunnel", "Snowflake", "obfs4", ".gst")


def swift_text(literal):
    """A Swift literal without interpolation reads as a JSON one."""
    if "\\(" in literal:
        raise ValueError(f"a key cannot be put together: {literal}")
    return json.loads(literal)


def used(root=HERE / "App"):
    """Every key written in the sources, with the places it takes."""
    keys = {}
    for source in sorted(root.rglob("*.swift")):
        text = source.read_text(encoding="utf8")
        plain = "\n".join(line for line in text.split("\n") if not line.lstrip().startswith("//"))
        found = [swift_text(match[1]) for match in CALL.finditer(plain)]
        if len(found) != len(ANY_CALL.findall(plain)):
            raise ValueError(f"{source.name}: a key of L() must be written out")
        for key in found:
            keys.setdefault(key, source.name)
    return keys


def catalogue(language):
    text = (UI / "lang" / language / "LC_MESSAGES" / "fly-ui.po").read_text(encoding="utf8").replace("\r\n", "\n")
    return {json.loads(entry[1]): json.loads(entry[2]) for entry in re.finditer(r'^msgid (".*")\nmsgstr (".*")$', text, re.M)}


def beside_english():
    """Russian that stands next to the English in the Rust code."""
    found = {}
    for source in sorted((UI / "src").rglob("*.rs")):
        for match in DYNAMIC.finditer(source.read_text(encoding="utf8")):
            try:
                key, russian = json.loads(match[1]), json.loads(match[2])
            except json.JSONDecodeError:
                continue
            if re.search("[А-Яа-яЁё]", russian):
                found.setdefault(key, russian)
    return found


def translations():
    """For every language: the words, and where a key has its own entry here."""
    own = json.loads(OWN.read_text(encoding="utf8"))
    tables = {language: catalogue(language) for language in LANGUAGES}
    for key, russian in beside_english().items():
        tables["ru"].setdefault(key, russian)
    shadowed = sorted(key for key in own if all(tables[language].get(key) for language in LANGUAGES))
    for language in LANGUAGES:
        for key, entry in own.items():
            tables[language].setdefault(key, entry.get(language, ""))
    return tables, own, shadowed


def problems(keys, tables, own):
    found = []
    for language in LANGUAGES:
        for key in sorted(keys):
            words = tables[language].get(key, "")
            if not words.strip():
                found.append((language, "missing", key))
                continue
            if key.count("{}") != words.count("{}"):
                found.append((language, "other placeholders", key))
            for word in VERBATIM:
                if re.search(rf"(?<!\w){re.escape(word)}(?!\w)", key) and word not in words:
                    found.append((language, f"lost {word}", key))
            if any(mark in words for mark in ("\ufffd", "<unk>", "%@", "%lld")):
                found.append((language, "broken text", key))
    for key in sorted(set(own) - set(keys)):
        found.append(("strings/apple.json", "not used", key))
    return found


def catalog(keys, tables):
    """A String Catalog. No key is a format of the system: `{}` is filled by
    `L()`, so that a percent sign in a text is only a percent sign."""
    strings = {}
    for key in sorted(keys):
        entry = {"extractionState": "manual", "localizations": {}}
        for language in LANGUAGES:
            entry["localizations"][APPLE.get(language, language)] = {"stringUnit": {"state": "translated", "value": tables[language][key]}}
        strings[key] = entry
    return {"sourceLanguage": "en", "strings": strings, "version": "1.0"}


def main(arguments):
    mode = arguments[0] if arguments else "check"
    keys = used()
    tables, own, shadowed = translations()
    if mode == "missing":
        for key in sorted(k for k in keys if any(not tables[language].get(k, "").strip() for language in LANGUAGES)):
            print(json.dumps(key, ensure_ascii=False), "|", keys[key])
        return 0
    found = problems(keys, tables, own)
    for where, what, key in found:
        print(where, what, ascii(key), file=sys.stderr)
    for key in shadowed:
        # not an error: the catalogue wins, and the entry here can go
        print("already in the catalogues, remove from strings/apple.json:", ascii(key))
    if found:
        return 1
    if mode == "build":
        target = Path(arguments[1])
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(json.dumps(catalog(keys, tables), ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf8", newline="\n")
    print(f"{len(keys)} texts in {len(LANGUAGES) + 1} languages, {len(own)} of them kept here")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
