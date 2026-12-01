#!/usr/bin/env python3
"""Mutations for the consent and display assertions of the 0.4.9 interface."""

import argparse
from contextlib import ExitStack
from pathlib import Path
import re
import subprocess


SOURCE = Path(__file__).resolve().parents[1]
SLINT = "ui/app/ui/marketplace.slint"
RUST = "ui/app/src/live/marketplace.rs"
CONSENT = "marketplace_layout_tests::consent_is_separate_and_direct_confirmation_is_per_action"
UNIT = "live::marketplace::tests::"
CASES = [
    ("enable before acknowledging the warning", CONSENT, [
        (SLINT, "enabled: root.read;", "enabled: true;"),
        (SLINT, "            if root.read {\n                Marketplace.configure(",
         "            if true {\n                Marketplace.configure("),
    ]),
    ("send a direct action before showing its warning", CONSENT, [
        (SLINT, 'public function confirm-board(action: string, id: string) {\n        if root.board-route == "direct" {',
         'public function confirm-board(action: string, id: string) {\n        if root.board-route != "direct" {'),
    ]),
    ("give an invalid contact link an acceptance action", UNIT + "ordinary_text_never_becomes_a_private_accept_action", [
        (RUST, "let card = crate::contact_card::app_link(raw, testnet).ok()?;",
         "let card = crate::contact_card::app_link(raw, testnet).unwrap_or_else(|_| "
         "crate::contact_card::Card { name: None, key: String::new(), address: None });"),
    ]),
    ("display a stale quote as recent", UNIT + "recent_trade_requires_time_and_does_not_change_the_listing_amount", [
        (RUST, "now.saturating_sub(time) > 900,", "now.saturating_sub(time) > 86_400,"),
    ]),
]


def run_case(source, case, anchors, cargo_config):
    label, test, edits = case
    with ExitStack() as cleanup:
        for file, expected, replacement in edits:
            path = (source / file).resolve()
            if not path.is_relative_to(source):
                raise ValueError(f"Mutation path is outside the disposable Source folder: {path}")
            original = path.read_bytes()
            content = original.decode("utf-8").replace("\r\n", "\n")
            if content.count(expected) != 1:
                print(f"{label}: expected one anchor in {file}", flush=True)
                return False
            if not anchors:
                cleanup.callback(path.write_bytes, original)
                path.write_text(content.replace(expected, replacement, 1), encoding="utf-8", newline="\n")
        if anchors:
            return True
        flags = [flag for path in cargo_config for flag in ("--config", path)]
        argv = ["cargo", "test", "--offline", "--locked", "--lib", "--features", "layout-audit",
                *flags, test, "--", "--exact"]
        try:
            result = subprocess.run(argv, cwd=source / "ui/app", capture_output=True,
                                    text=True, encoding="utf-8", errors="replace", timeout=1800)
        except subprocess.TimeoutExpired:
            print(f"{label}: timed out", flush=True)
            return False
    caught = result.returncode and re.search(rf"^test {re.escape(test)} \.\.\. FAILED$", result.stdout, re.MULTILINE)
    print(f"{label}: {'caught' if caught else 'missed or could not run'}", flush=True)
    if not caught:
        print((result.stdout + result.stderr)[-2500:], flush=True)
    return bool(caught)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    parser.add_argument("--checkout", type=Path, help="disposable checkout with a .grinsight-ui-mutation marker")
    parser.add_argument("--only", nargs="+", type=int, choices=range(1, len(CASES) + 1))
    parser.add_argument("--cargo-config", action="append", default=[])
    args = parser.parse_args()
    source = SOURCE
    if not args.check_anchors:
        if args.checkout is None:
            parser.error("Pass --checkout to mutate a separate, disposable checkout.")
        checkout = args.checkout.resolve()
        source = (checkout / "Source").resolve()
        if not (checkout / ".grinsight-ui-mutation").is_file() \
                or source == SOURCE or not source.is_relative_to(checkout):
            parser.error("The checkout must be separate from this checkout and marked as disposable.")
    cases = [case for i, case in enumerate(CASES, 1) if args.only is None or i in args.only]
    passed = sum(run_case(source, case, args.check_anchors, args.cargo_config) for case in cases)
    print(f"{'anchors' if args.check_anchors else 'mutations caught'}: {passed}/{len(cases)}")
    return int(passed != len(cases))


if __name__ == "__main__":
    raise SystemExit(main())
