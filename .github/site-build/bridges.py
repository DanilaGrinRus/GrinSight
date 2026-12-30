#!/usr/bin/env python3
"""Writes site/bridges.json: the bridges built into Tor Browser, as the Tor
Project publishes them. A wallet takes the list when Tor and the Tor Project's
CDN are both blocked (ADR-085). Only the public built-in bridges are taken;
the ones the service hands out one by one would be burnt by publishing them.

When the service does not answer, the list now on the site is kept."""
import json
import re
import socket
import ssl
import sys
import urllib.request
from pathlib import Path

SERVICE = "https://bridges.torproject.org/moat/circumvention/builtin"
LIVE = "https://danilagrinrus.github.io/GrinSight/bridges.json"
TARGET = Path(__file__).resolve().parents[2] / "site" / "bridges.json"
KINDS = {"obfs4": "obfs4", "snowflake": "snowflake", "meek": "meek_lite"}
LINE = re.compile(r"^[a-z0-9_]+ (\d{1,3}(\.\d{1,3}){3}|\[[0-9a-fA-F:]+\]):\d{1,5} [0-9A-Fa-f]{40}( [A-Za-z0-9_-]+=\S+)*$")
MOST = 200_000


def get(url):
    with urllib.request.urlopen(url, timeout=30) as answer:
        data = answer.read(MOST + 1)
    if len(data) > MOST:
        raise ValueError("the list is too large")
    return json.loads(data)


def answers(front):
    """Whether a front still has a certificate for its own name."""
    try:
        with socket.create_connection((front, 443), timeout=10) as raw:
            with ssl.create_default_context().wrap_socket(raw, server_hostname=front):
                return True
    except (OSError, ssl.SSLError):
        return False


def tidy(line, alive):
    """The line without fronts that do not answer; None when none is left."""
    if not LINE.match(line) or len(line) > 2048:
        return None
    words = []
    for word in line.split(" "):
        if word.startswith("fronts="):
            good = [front for front in word[7:].split(",") if alive(front)]
            if not good:
                return None
            word = "fronts=" + ",".join(good)
        words.append(word)
    return " ".join(words)


def settings(given, alive):
    found = []
    for kind, word in KINDS.items():
        lines = [tidy(line, alive) for line in given.get(kind, []) if isinstance(line, str) and line.split(" ")[0] == word]
        # the service repeats some lines
        lines = list(dict.fromkeys(line for line in lines if line))[:16]
        if lines:
            found.append({"bridges": {"type": kind, "source": "builtin", "bridge_strings": lines}})
    return found


def main():
    known = {}

    def alive(front):
        if front not in known:
            known[front] = answers(front)
        return known[front]

    try:
        found = settings(get(SERVICE), alive)
        if not found:
            raise ValueError("no usable bridge")
        text = json.dumps({"settings": found}, indent=1) + "\n"
    except (OSError, ValueError) as why:
        print(f"the service gave no list ({why}); the one on the site is kept", file=sys.stderr)
        try:
            text = json.dumps(get(LIVE), indent=1) + "\n"
        except (OSError, ValueError) as none:
            print(f"and there is none on the site ({none})", file=sys.stderr)
            return
    TARGET.write_text(text, encoding="utf-8", newline="\n")
    print(f"{TARGET.name}: {text.count(' iat-mode=') + text.count('url=')} bridges")


if __name__ == "__main__":
    main()
