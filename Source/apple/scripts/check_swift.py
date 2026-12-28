"""What the Swift sources of the window may not hold (ADR-073).

There is no compiler for Swift on the machine most of this is written on, so
the rules that can be read off the text are held here: no network of its own, no
log, no money in floating point, no words outside the catalogue. Python's
standard library only.
"""
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]

# A pattern, why it is not allowed, and the files it is allowed in.
RULES = (
    (r"\b(?:URLSession|WKWebView|AsyncImage|NWConnection|NWListener|NSURLConnection|CFSocket|CFStreamCreate\w*)\b|^\s*import (?:Network|WebKit|CFNetwork)\b",
     "the window has no network of its own", ()),
    (r"\b(?:print|debugPrint|dump|NSLog|os_log)\s*\(|\bLogger\s*\(", "nothing is logged", ()),
    (r"\b(?:UserDefaults|NSUbiquitousKeyValueStore)\b|@(?:AppStorage|SceneStorage)\b", "settings live with the wallet, not with the system", ()),
    (r"\b(?:Double|Float|CGFloat|Decimal|NumberFormatter)\b", "money is a text of digits that only Rust turns into a sum",
     ("GrinSightKit/Sources/JSONValue.swift", "GrinSightKit/Sources/Models.swift", "GrinSightKit/Sources/Helpers.swift",
      "App/Shared/Theme.swift")),  # the last one: the colours of the themes
    (r"\btry!|\bas!|\bfatalError\s*\(|\bpreconditionFailure\s*\(|\bunsafeBitCast\b", "an unexpected answer is said, not a crash", ()),
    (r"\b(?:Text|Button|Label|Toggle|Picker|TextField|SecureField|Section|ProgressView|DisclosureGroup|LabeledContent|navigationTitle|accessibilityLabel|Hint)\(\s*\"",
     "words go through L()", ()),
    (r"^\s*import (?!Foundation$|SwiftUI$|AppKit$|Observation$|Darwin$|os$|UniformTypeIdentifiers$|UserNotifications$|CoreImage\.CIFilterBuiltins$|Security$|UIKit$|CGrinSightHost$|CGrinSight$|GrinSightKit$)\w",
     "no module that ADR-073 does not name", ()),
    (r"^\s*import Security\b|\bSecItem\w+\(", "the Keychain is asked in one place (ADR-074)", ("GrinSightKit/Sources/KeychainVault.swift",)),
    (r"^\s*import UIKit\b", "what only a phone has lies in one folder", ("App/iOS/GrinSightApp.swift", "App/iOS/Platform.swift")),
    (r"^\s*import CGrinSightHost\b|\bgs_host_\w+\(", "the wallet inside the program is started in one place", ("GrinSightKit/Sources/EmbeddedHost.swift",)),
    (r"\?[^\n]*\s:\s(?:try|await)\b|\?\?\s*(?:try|await)\b", "the compiler takes no try or await to the right of an operator", ()),
    (r"DEVELOPMENT_TEAM|PROVISIONING_PROFILE|[A-Z]:\\\\Users|/Users/\w+", "no identity and no personal path", ()),
)


def code(text):
    """The text without its comments. Line breaks stay."""
    text = re.sub(r"/\*.*?\*/", lambda m: "\n" * m[0].count("\n"), text, flags=re.S)
    return "\n".join("" if line.lstrip().startswith("//") else re.sub(r"(?<![:\"])//[^\"]*$", "", line) for line in text.split("\n"))


def silent(sources):
    """Functions that give nothing back. A name that also gives something
    somewhere is left out: the text alone does not tell the two apart."""
    nothing, something = set(), set()
    for text in sources:
        for name, tail in re.findall(r"\bfunc (\w+)(?:<[^>]*>)?(\([^{]*)\{", text):
            (something if "->" in tail.rsplit(")", 1)[1] else nothing).add(name)
    return nothing - something


def balanced(text):
    """Brackets outside of strings close in the order they open."""
    pairs, stack = {")": "(", "]": "[", "}": "{"}, []
    line = 1
    index = 0
    in_string = []  # depths of brackets at which an interpolation returns to its string
    quoted = False
    while index < len(text):
        sign = text[index]
        if sign == "\n":
            line += 1
        if quoted:
            if sign == "\\" and text[index + 1:index + 2] == "(":
                stack.append(("(", line))
                in_string.append(len(stack))
                quoted = False
                index += 1
            elif sign == "\\":
                index += 1
            elif sign == '"':
                quoted = False
        elif sign == '"':
            quoted = True
        elif sign in "([{":
            stack.append((sign, line))
        elif sign in pairs:
            if not stack or stack[-1][0] != pairs[sign]:
                return line
            if sign == ")" and in_string and in_string[-1] == len(stack):
                in_string.pop()
                quoted = True
            stack.pop()
        index += 1
    return stack[-1][1] if stack else (line if quoted else 0)


def check(root=HERE):
    found = []
    sources = sorted(path for folder in ("App", "GrinSightKit/Sources", "GrinSightKit/Tests") for path in (root / folder).rglob("*.swift"))
    quiet = silent([code(source.read_text(encoding="utf8")) for source in sources])
    for source in sources:
        name = source.relative_to(root).as_posix()
        text = code(source.read_text(encoding="utf8"))
        tests = "/Tests/" in name
        for pattern, why, allowed in RULES:
            if name in allowed:
                continue
            if tests and why in ("words go through L()", "an unexpected answer is said, not a crash", "no module that ADR-073 does not name"):
                continue
            for match in re.finditer(pattern, text, re.M):
                found.append(f"{name}:{text.count(chr(10), 0, match.start()) + 1}: {why}: {match[0].strip()}")
        for match in re.finditer(r"\blet \w+ = try\? await [\w.]*?(\w+)\(", text):
            if match[1] in quiet:
                found.append(f"{name}:{text.count(chr(10), 0, match.start()) + 1}: {match[1]}() gives nothing to keep: {match[0]}")
        broken = balanced(text)
        if broken:
            found.append(f"{name}:{broken}: a bracket or a quote does not close")
    return sources, found


if __name__ == "__main__":
    sources, found = check()
    for line in found:
        print(line, file=sys.stderr)
    print(f"{len(sources)} Swift files, {len(found)} remarks")
    raise SystemExit(1 if found or not sources else 0)
