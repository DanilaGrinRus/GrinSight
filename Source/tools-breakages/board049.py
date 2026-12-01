#!/usr/bin/env python3
"""Offline GrinSight board regressions and targeted disposable mutations."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import re
import subprocess

SOURCE = Path(__file__).resolve().parents[1]
HOST = "paycore/host"
TRANSPORT = "transport/board-nostr"
BOARD = f"{HOST}/src/board.rs"
RELAY = f"{TRANSPORT}/src/main.rs"
LISTING = f"{TRANSPORT}/src/listing.rs"
CONSENT = "consent_gates_module_and_outlives_restart_without_enabling_other_routes"
PAUSE = "pausing_abandons_ephemeral_work_and_clears_both_feed_scopes"
CURSOR = "board_host_replies_are_bounded_and_offer_a_cursor_for_remaining_content"
REPLY = "direct_reader_writes_no_auth_or_tags_and_positive_ok_is_needed_for_write"

CASES = [
    (HOST, CONSENT, "enable without notice consent", BOARD,
     'if enabled && !flag(params, "confirmed") {',
     'if !cfg!(test) && enabled && !flag(params, "confirmed") {'),
    (HOST, CONSENT, "allow direct even when the board itself is off", BOARD,
     'if direct && (!saved.enabled || !flag(params, "confirmed")) {',
     'if direct && !flag(params, "confirmed") {'),
    (HOST, CONSENT, "retain the direct grant when disabling the module", BOARD,
     "if !enabled { saved.direct_allowed = false; }",
     "if !enabled && !cfg!(test) { saved.direct_allowed = false; }"),
    (HOST, PAUSE, "keep the old in-memory timeline on pause", BOARD,
     "self.feed = [Vec::new(), Vec::new()];",
     "if !cfg!(test) { self.feed = [Vec::new(), Vec::new()]; }"),
    (HOST, "discard_cross_listing_reply_before_delivering_a_valid_incoming_message",
     "retry a crossed-listing envelope forever", BOARD,
     'if id != listing || hash_bytes(&sender).is_none() || hash_bytes(&message_id).is_none() {\n'
     '                    self.pending_done.push_back(outer_id);',
     'if id != listing || hash_bytes(&sender).is_none() || hash_bytes(&message_id).is_none() {\n'
     '                    drop(outer_id);'),
    (HOST, "favorite_reply_authentication_stays_pinned_to_the_listing_author",
     "fail to consume an outsider envelope to a favorite", BOARD,
     'if self.saved.favorites.get(&listing).is_some_and(|item| item.view.author != sender) {\n'
     '                    self.pending_done.push_back(outer_id);',
     'if self.saved.favorites.get(&listing).is_some_and(|item| item.view.author != sender) {\n'
     '                    drop(outer_id);'),
    (HOST, "an_unconfirmed_withdrawal_is_kept_until_both_writes_are_accepted",
     "archive after a partial withdrawal acknowledgment", BOARD,
     "own.archived = edit == Edit::Withdraw && accepted;",
     "own.archived = edit == Edit::Withdraw;"),
    (HOST, CURSOR, "send the entire feed from the host in a single line", BOARD,
     "let page: Vec<_> = found.by_ref().take(PAGE_SIZE).collect();",
     "let page: Vec<_> = found.by_ref().collect();"),
    (HOST, CURSOR, "return all messages from every conversation", BOARD,
     'if Some(key) != selected { return json!({"id":key,"messages":[]}); }',
     'if Some(key) != selected { return json!({"id":key,"messages":messages}); }'),
    (TRANSPORT, REPLY, "include the signed board tag in the direct read query", RELAY,
     "Route::Direct => filter.since(Timestamp::from_secs(now.saturating_sub(WIDE_SECS))),",
     "Route::Direct => filter.since(Timestamp::from_secs(now.saturating_sub(WIDE_SECS)))\n"
     "            .custom_tag(SingleLetterTag::lowercase(Alphabet::A), coordinate),"),
    (TRANSPORT, "replaces_by_key_and_identifier_applies_limits_and_expiry",
     "retain expired listings", LISTING,
     "if expires <= now || expires <= created",
     "if expires <= created"),
    (HOST, "an_unconfirmed_withdrawal_is_kept_until_both_writes_are_accepted",
     "treat a missing deletion acknowledgment as accepted", BOARD,
     "let accepted = status == Delivery::Accepted && (edit != Edit::Withdraw || deletion == Some(Delivery::Accepted));",
     "let accepted = status == Delivery::Accepted && deletion.is_none_or(|status| status == Delivery::Accepted);"),
]


def select_edits(case, stack, mutate):
    crate, name, description, file, old, new = case
    path = SOURCE / file
    original = path.read_bytes()
    source = original.decode("utf-8").replace("\r\n", "\n")
    if source.count(old) != 1:
        print(f"anchor must be unique: {description} ({file})", flush=True)
        return False
    if mutate:
        stack.callback(path.write_bytes, original)
        path.write_text(source.replace(old, new, 1), encoding="utf-8", newline="\n")
    return True


def run_test(crate, function, cargo_config, target_dir):
    name = f"board::tests::{function}" if crate == HOST else f"tests::{function}"
    options = ["--lib"] if crate == HOST else ["--bin", "fly-board"]
    command = ["cargo", "test", "--offline", "--locked", "--target-dir", str(target_dir)]
    for config in cargo_config:
        command += ["--config", config]
    command += options + [name, "--", "--exact"]
    try:
        result = subprocess.run(command, cwd=SOURCE / crate, capture_output=True,
                                text=True, encoding="utf-8", errors="replace", timeout=900)
    except subprocess.TimeoutExpired:
        print(f"test timeout: {name}", flush=True)
        return None
    passed = re.search(rf"^test {re.escape(name)} \.\.\. ok$", result.stdout, re.MULTILINE)
    failed = re.search(rf"^test {re.escape(name)} \.\.\. FAILED$", result.stdout, re.MULTILINE)
    if result.returncode == 0 and passed:
        return True
    if result.returncode != 0 and failed:
        return False
    print((result.stdout + result.stderr)[-4000:], flush=True)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check-anchors", action="store_true")
    mode.add_argument("--regressions", action="store_true")
    mode.add_argument("--mutate-copy", action="store_true")
    parser.add_argument("--only", nargs="+", type=int, choices=range(1, len(CASES) + 1))
    parser.add_argument("--cargo-config", action="append", default=[])
    parser.add_argument("--target-dir", type=Path)
    args = parser.parse_args()

    if args.mutate_copy and not (SOURCE.parent / "board049-disposable").is_file():
        parser.error("mutations require a disposable source copy marked board049-disposable")
    if not args.check_anchors and (not args.target_dir or not args.target_dir.is_absolute()):
        parser.error("a separate absolute --target-dir is required for test execution")

    passed = 0
    recorded_baseline = {}
    selected = [(n, case) for n, case in enumerate(CASES, 1) if not args.only or n in args.only]
    for number, case in selected:
        crate, test, description, *_ = case
        with ExitStack() as stack:
            if not select_edits(case, stack, args.mutate_copy):
                continue
            if args.check_anchors:
                okay = True
            elif args.mutate_copy:
                okay = run_test(crate, test, args.cargo_config, args.target_dir) is False
            else:
                key = (crate, test)
                if key not in recorded_baseline:
                    recorded_baseline[key] = run_test(crate, test, args.cargo_config, args.target_dir)
                okay = recorded_baseline[key] is True
        print(f"{'pass' if okay else 'missing'} {number}: {description}", flush=True)
        passed += int(okay)
    print(f"checks passed: {passed}/{len(selected)}", flush=True)
    return int(passed != len(selected))


if __name__ == "__main__":
    raise SystemExit(main())
