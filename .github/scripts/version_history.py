"""Keep the two views of the history up to date after a release.

  python .github/scripts/version_history.py            # shows what is missing
  python .github/scripts/version_history.py --write    # adds it locally, pushes nothing

1. The branch `versions`: one commit per version with exactly the files of its tag.
2. Documents/COMMITS.md and the table of versions in both READMEs.
"""
import re
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
URL = "https://github.com/DanilaGrinRus/GrinSight"
WHO = ["-c", "user.name=GrinSight candidate builder", "-c", "user.email=build@localhost"]
SHOWN = 6


def git(*args, text=None):
    done = subprocess.run(["git", *args], cwd=ROOT, input=text, capture_output=True, text=True, encoding="utf-8")
    if done.returncode:
        raise SystemExit("git " + " ".join(args[:3]) + ": " + done.stderr.strip())
    return done.stdout.strip()


def one_commits():
    """Version -> (its commit in `versions`, its date), newest first."""
    out = {}
    for line in git("log", "--format=%H %s", "versions").splitlines():
        found = re.fullmatch(r"([0-9a-f]{40}) GrinSight (\S+) \((\d{4}-\d\d-\d\d)\)", line)
        if found:
            out[found[2]] = (found[1], found[3])
    return out


def summary(version):
    """The title and the two paragraphs of a version in the change log."""
    log = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    found = re.search(rf"^## {re.escape(version)} · (.+?) / (.+?)\n(.*?)(?=^## |\Z)", log, re.S | re.M)
    if not found:
        raise SystemExit(f"CHANGELOG.md says nothing of {version}")
    words = [p.strip() for p in found[3].split("\n\n") if p.strip() and not p.lstrip().startswith("[")]
    return found[1], found[2], words[:2]


def missing(known):
    tags = [t for t in git("tag", "--list", "v*", "--sort=creatordate").splitlines() if re.fullmatch(r"v\d+\.\d+\.\d+[A-Z]?", t)]
    last = "v" + next(iter(known))
    later = [t for t in tags if t != last and not subprocess.run(["git", "merge-base", "--is-ancestor", t, last], cwd=ROOT).returncode == 0
             and subprocess.run(["git", "merge-base", "--is-ancestor", last, t], cwd=ROOT).returncode == 0]
    return last, sorted(later, key=lambda t: int(git("rev-list", "--count", t)))


def add_commit(before, tag):
    version, date = tag[1:], git("log", "-1", "--format=%cs", tag)
    _, title, words = summary(version)
    english = words[1] if len(words) > 1 else words[0]
    text = (f"GrinSight {version} ({date})\n\n{title}.\n\n{english}\n\nEverything that changed since {before}, in one commit.\n"
            f"The files are exactly those of the tag {tag}.\n\n{URL}/releases/tag/{tag}\n"
            f"Separate commits: {URL}/compare/{before}...{tag}\n\nAI assisted\n")
    commit = git(*WHO, "commit-tree", f"{tag}^{{tree}}", "-p", "versions", "-F", "-", text=text)
    git("update-ref", "refs/heads/versions", commit)
    return version, commit, date


def section(before, version, commit, date):
    rows = [line.split(" ", 1) for line in git("log", "--no-merges", "--format=%H %s", f"{before}..v{version}").splitlines()]
    listed = "\n".join(f"- [`{h[:8]}`]({URL}/commit/{h[:12]}) {s}" for h, s in rows)
    return (f"## GrinSight {version} · {date}\n\n[v{version}]({URL}/tree/v{version}) · [{before} → v{version}]({URL}/compare/{before}...v{version})"
            f" · [одним коммитом / in one commit]({URL}/commit/{commit})\n\n<details><summary>Коммиты / Commits: {len(rows)}</summary>\n\n{listed}\n\n</details>\n\n")


def table(known, russian):
    order = list(known)
    head = ("| Версия | Главное | Посмотреть |\n|---|---|---|\n" if russian else "| Version | In short | See |\n|---|---|---|\n")
    rows = ""
    for version, before in list(zip(order, order[1:]))[:SHOWN]:
        ru, en, _ = summary(version)
        count = git("rev-list", "--count", "--no-merges", f"v{before}..v{version}")
        note = f"Documents/RELEASE-{version}.md#" + ("ru" if russian else "en")
        if not (ROOT / note.split("#")[0]).exists():
            note = f"{URL}/releases/tag/v{version}"
        names = ("что нового", "все правки кода", f"коммиты: {count}") if russian else ("what is new", "all code changes", f"commits: {count}")
        rows += (f"| **{version}**, {known[version][1]} | {ru if russian else en} | [{names[0]}]({note}) · [{names[1]}]({URL}/commit/{known[version][0]})"
                 f" · [{names[2]}]({URL}/compare/v{before}...v{version}) |\n")
    return head + rows


def put_table(name, known, russian):
    path = ROOT / name
    text = path.read_text(encoding="utf-8")
    start, end = "<!-- versions:start -->\n", "<!-- versions:end -->"
    if text.count(start) != 1 or text.count(end) != 1:
        raise SystemExit(f"{name}: the marks of the table are missing")
    head, rest = text.split(start)
    path.write_text(head + start + table(known, russian) + end + rest.split(end)[1], encoding="utf-8", newline="\n")


def main():
    write = "--write" in sys.argv[1:]
    known = one_commits()
    before, tags = missing(known)
    print("versions ends at", before, "| to add:", ", ".join(tags) or "nothing")
    if not write:
        return
    for tag in tags:
        version, commit, date = add_commit(before, tag)
        path = ROOT / "Documents/COMMITS.md"
        text = path.read_text(encoding="utf-8")
        at = text.index("## GrinSight ")
        path.write_text(text[:at] + section(before, version, commit, date) + text[at:], encoding="utf-8", newline="\n")
        before = tag
        print("added", version, commit[:8])
    known = one_commits()
    put_table("README.md", known, False)
    put_table("README.ru.md", known, True)


if __name__ == "__main__":
    main()
