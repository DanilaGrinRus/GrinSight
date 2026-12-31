#!/usr/bin/env python3
"""Writes the bridges built into Tor Browser to the given file, as the Tor
Project publishes them; bridges.yml keeps it in the branch `bridges`. A wallet takes the list when Tor and the Tor Project's
CDN are both blocked (ADR-085). Only the public built-in bridges are taken;
the ones the service hands out one by one would be burnt by publishing them.

When the service does not answer, the file is left as it is."""
import json
import re
import socket
import ssl
import sys
import urllib.request
from pathlib import Path

SERVICE = "https://bridges.torproject.org/moat/circumvention/builtin"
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


# The Tor Project writes its one meek bridge without a fingerprint, and the Tor
# of the wallet wants one for every bridge (ui/app/tor/newer_bridges.json).
MEEK = "meek_lite 192.0.2.20:80 "
MEEK_NAME = "255EE68D31F265C768A43907EB00449D674F0FD2 "


def tidy(line, alive):
    """The line without fronts that do not answer; None when none is left."""
    if line.startswith(MEEK + "url="):
        line = MEEK + MEEK_NAME + line[len(MEEK):]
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


def main(target):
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
        print(f"the service gave no list ({why}); the last one is kept", file=sys.stderr)
        return False
    target.write_text(text, encoding="utf-8", newline="\n")
    print(f"{target.name}: {text.count(' iat-mode=') + text.count('url=')} bridges")
    return True


if __name__ == "__main__":
    sys.exit(0 if main(Path(sys.argv[1])) else 1)
