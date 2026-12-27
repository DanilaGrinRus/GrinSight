"""Compare the crates of the window with Slint's original Rust.

    python check.py --dep-info <Cargo .d file of the final UI>
    python check.py <layout/parts> <style>

The generator moves whole components between crates and gives lasting names to
numbered things. Here both sides are brought to one form by other means, and
every component, window and translation must be the same, once each.
"""
import argparse
from collections import Counter
from pathlib import Path
import re

WORD = rb'[A-Za-z0-9_\x80-\xff]'
# Longest first: raw strings, strings, characters, words; the rest one by one.
TOKEN = re.compile(
    rb'b?r"[^"]*"|b?r#".*?"#|b?r##".*?"##|b?"(?:[^"\\]|\\.)*"|\'(?:\\[^u]|\\u\{\w+\}|[^\\\'])\'|r#' + WORD + rb'+|'
    + WORD + rb'+|\S', re.S)
OPEN, CLOSE = frozenset((b"(", b"[", b"{")), frozenset((b")", b"]", b"}"))


def tokens(source):
    return TOKEN.findall(source)


def from_deps(path):
    """The files Cargo really used for this binary."""
    text = path.read_text(encoding="utf-8").replace("\\ ", " ").replace("\\", "/")
    found = set(re.findall(r"layout/parts/([a-z0-9-]+)/(fluent|material|cupertino)\.rs(?=\s|$)", text))
    styles = {style for _, style in found}
    if len(styles) != 1:
        raise ValueError(f"Missing or mixed window code in {path}")
    return styles.pop(), {name for name, _ in found}


def items(stream):
    """Whole items of a token stream; attributes stay with their item."""
    depth, start = 0, 0
    for i, token in enumerate(stream):
        if token in OPEN:
            depth += 1
        elif token in CLOSE:
            depth -= 1
        if not depth and (token == b";" or token == b"}" and stream[i + 1:i + 2] != [b";"]):
            yield stream[start:i + 1]
            start = i + 1
    if start != len(stream):
        raise ValueError("Unfinished code")


LAYOUT = re.compile(rb"(?:r#)?layout_info_\d+").fullmatch


def one_form(stream, strings, resources, names):
    """No visibility, no numbers of layout variables, translations in place."""
    out, layouts, i = [], {}, 0
    while i < len(stream):
        token = stream[i]
        if token[:1] not in b"p_Srl" or token not in names and not LAYOUT(token):
            out.append(token)
            i += 1
            continue
        if token == b"pub":
            i += 4 if stream[i + 1:i + 4] == [b"(", b"super", b")"] else 1
            continue
        if token == b"_SLINT_TRANSLATED_STRINGS":
            out.append(strings[int(stream[i + 2].removesuffix(b"usize"))])
            i += 4
            continue
        if token in strings:
            token = strings[token]
        elif token in resources:
            token = resources[token]
        else:
            token = b"layout_info_%d" % layouts.setdefault(token.removeprefix(b"r#"), len(layouts))
        out.append(token)
        i += 1
    return b" ".join(out)


def module(source):
    """What is inside `mod slint_generatedApp { ... }`."""
    stream = tokens(source)
    start = stream.index(b"slint_generatedApp") + 2
    depth = 1
    for i in range(start, len(stream)):
        if stream[i] in OPEN:
            depth += 1
        elif stream[i] in CLOSE:
            depth -= 1
            if not depth:
                first = start
                while stream[first:first + 3] == [b"#", b"!", b"["]:  # attributes of the module
                    first = stream.index(b"]", first) + 1
                return stream[first:i], stream[i + 1:], stream[start:first]
    raise ValueError("Unfinished module")


def name_of(item, word):
    return item[item.index(word) + 1]


def resource(item, folder):
    """A resource is its file, wherever the sources are."""
    text = b"".join(item[item.index(b"="):])
    path = re.search(rb'include_bytes!\("((?:[^"\\]|\\.)*)"\)', text)
    if not path:
        return b"RESOURCE " + text
    file = Path(path[1].decode().replace("\\\\", "\\"))
    return b"RESOURCE " + str((folder / file).resolve()).encode()


def is_item(item, word):
    before = item[:item.index(word)] if word in item[:12] else [b"{"]
    return b"{" not in before and b"=" not in before


def gather(stream, folder, strings, resources):
    """Counter of all items in one form. Imports are Cargo's own business."""
    found, plain = Counter(), []
    for item in items(stream):
        if is_item(item, b"use") or is_item(item, b"const") and b"_SLINT_TRANSLATED_STRINGS" in item[:6]:
            if b"_SLINT_TRANSLATED_STRINGS" in item[:6]:
                table = item[item.index(b"=") + 1:-1]
                body = table[table.index(b"[") + 1:-1]
                depth, start, texts = 0, 0, []
                for i, token in enumerate(body + [b","]):
                    depth += (token in OPEN) - (token in CLOSE)
                    if token == b"," and not depth:
                        if body[start:i]:
                            texts.append(b"".join(body[start:i]))
                        start = i + 1
                strings.update(enumerate(texts))
            continue
        if is_item(item, b"static"):
            name = name_of(item, b"static")
            if name.startswith(b"_T_"):
                text = b"".join(item[item.index(b"=") + 1:-1])
                if strings.setdefault(name, text) != text:
                    raise ValueError(f"Two texts for {name!r}")
                continue
            if name.startswith((b"SLINT_EMBEDDED_RESOURCE_", b"SLINT_RESOURCE_")):
                resources[name] = resource(item, folder)
                found[b"static " + resources[name]] += 1
                continue
        plain.append(item)
    return found, plain


def side(files, folder_of):
    """Everything in these files, in one form."""
    strings, resources, left, found, attributes, ends = {}, {}, [], Counter(), set(), []
    for file in files:
        stream, after, header = module(file.read_bytes())
        attributes.add(b"".join(header))
        ends.append(after)
        some, plain = gather(stream, folder_of(file), strings, resources)
        found += some
        left += plain
    names = {b"pub", b"_SLINT_TRANSLATED_STRINGS", *(s for s in strings if isinstance(s, bytes)), *resources}
    found.update(one_form(i, strings, resources, names) for i in left)
    return found, attributes, ends


def check(parts, style, used=None):
    folders = {f.parent.name: f for f in parts.glob(f"*/{style}.rs") if (f.parent / "Cargo.toml").is_file()}
    if used is not None and used != set(folders):
        raise ValueError(f"The binary was built from other crates: {sorted(used ^ set(folders))}")
    last = folders.pop("windows")
    # Original paths are absolute; pathlib then ignores the folder before them.
    want, header, (exports,) = side([parts / f"slint-{style}.rs"], lambda f: parts)
    have, headers, _ = side(sorted(folders.values()), lambda f: f.parent)
    for title, difference in (("Missing", want - have), ("Unexpected", have - want)):
        for item in difference:
            raise ValueError(f"{title} {sum(difference.values())} items, first: {item[:200]!r}")
    facade = tokens(last.read_bytes())
    if header != headers or not exports or facade[-len(exports):] != exports:
        raise ValueError("Attributes or exports changed")
    components = sum(b"mod sc_" in i[:200] for i in have)
    print("PASS", style, components, "components,", sum(have.values()), "items,", len(folders) + 1, "crates")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("parts", nargs="?", type=Path)
    parser.add_argument("style", nargs="?")
    parser.add_argument("--dep-info", type=Path, help="Cargo .d file of the final UI")
    args = parser.parse_args()
    if args.dep_info:
        style, used = from_deps(args.dep_info)
        check(Path(__file__).resolve().parent / "parts", style, used)
    elif args.parts and args.style:
        check(args.parts.resolve(), args.style)
    else:
        parser.error("name a .d file, or a folder and a style")
