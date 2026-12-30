#!/usr/bin/env python3
"""Exercise OrkoSwap guard regressions and mutants in a disposable copy."""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
from uuid import uuid4


SOURCE = Path(__file__).resolve().parents[1]
PIPE = "paycore/exchange-pipe"
TRANSPORT = "transport/exchange-orkoswap"
CONTRACT_TEST = ("--test", "contracts")
HELPER_TEST = ("--no-default-features", "--lib")

CASES = [
    (
        "accept HTTP redirects",
        TRANSPORT, HELPER_TEST, "tests::canned_wire_pins_onion_and_rejects_redirects",
        "src/http.rs", "200 | 201 | 401 => (),", "200 | 201 | 302 | 401 => (),",
    ),
    (
        "display a price without a confirmed daily trade",
        TRANSPORT, HELPER_TEST, "tests::price_requires_fresh_trade_or_proven_empty_window",
        "src/model.rs", "Ok((PriceStatus::Unknown, None, None))\n}",
        "Ok((PriceStatus::NoRecentTrades, None, None))\n}",
    ),
    (
        "ignore the exchange-wide stop",
        TRANSPORT, HELPER_TEST, "tests::public_api_timing_and_cross_asset_isolation",
        "src/model.rs", "if status.kill_switch {", "if status.kill_switch && !cfg!(test) {",
    ),
    (
        "allow login without a 2FA code",
        TRANSPORT, HELPER_TEST, "tests::login_requires_six_digit_two_factor_code",
        "src/lib.rs", "let valid_code = valid_totp(totp);", "let valid_code = totp.is_empty() || valid_totp(totp);",
    ),
    (
        "accept a malformed login reply",
        TRANSPORT, HELPER_TEST, "tests::bearer_is_validated_and_handed_to_host_only_when_requested",
        "src/model.rs", '#[serde(rename = "totp_enabled")]', '#[serde(rename = "totp_enabled", default)]',
    ),
    (
        "ignore the confirmed withdrawal fee",
        PIPE, CONTRACT_TEST, "withdrawal_rejects_wrong_sum_fee_or_time",
        "src/lib.rs", "self.fee <= fee_limit && self.terms_match(amount, now)",
        "(self.fee <= fee_limit || self.fee.is_positive()) && self.terms_match(amount, now)",
    ),
    (
        "accept a different side in order acknowledgement",
        TRANSPORT, HELPER_TEST, "tests::an_order_is_sent_once_and_its_answer_is_read",
        "src/model.rs", "|| side(&answer) != Some(order.side)", "|| (side(&answer) != Some(order.side) && !cfg!(debug_assertions))",
    ),
    (
        "treat an incomplete orders page as proof of absence",
        PIPE, CONTRACT_TEST, "unknown_order_stays_unknown_without_complete_post_deadline_pages",
        "src/orders.rs", "if orders.complete\n        && trades.complete",
        "if (orders.complete || cfg!(debug_assertions))\n        && trades.complete",
    ),
    (
        "send requests faster than one every two seconds",
        TRANSPORT, HELPER_TEST, "tests::public_api_timing_and_cross_asset_isolation",
        "src/lib.rs", "Duration::from_secs(2);", "Duration::ZERO;",
    ),
    (
        "hand a token to the host without remember consent",
        TRANSPORT, HELPER_TEST, "tests::bearer_is_validated_and_handed_to_host_only_when_requested",
        "src/lib.rs", "let saved = remember.then(", "let saved = (remember || cfg!(test)).then(",
    ),
    (
        "accept a deposit reply for a different amount",
        TRANSPORT, HELPER_TEST, "tests::money_calls_require_matching_reply_and_never_repeat_finish",
        "src/model.rs", "accepted.amount != expected ||", "(accepted.amount != expected && !cfg!(test)) ||",
    ),
    (
        "finish a withdrawal with a different offer key",
        TRANSPORT, HELPER_TEST, "tests::money_calls_require_matching_reply_and_never_repeat_finish",
        "src/lib.rs", "self.finish_key.expose() == key.expose()", "(self.finish_key.expose() == key.expose() || cfg!(test))",
    ),
    (
        "ignore the fee read before starting a GRIN withdrawal",
        TRANSPORT, HELPER_TEST, "tests::a_fee_above_fresh_grin_tariff_cancels_before_slate_exchange",
        "src/lib.rs", "if offer.fee > fee_limit {", "if offer.fee > fee_limit && !cfg!(test) {",
    ),
    (
        "send an order finer than the exchange takes",
        PIPE, CONTRACT_TEST, "a_limit_order_takes_only_the_digits_the_exchange_takes",
        "src/trading.rs", "&& price.within_places(price_places)",
        "&& (price.within_places(price_places) || cfg!(debug_assertions))",
    ),
    (
        "call a lost order answer a plain failure",
        TRANSPORT, HELPER_TEST, "tests::a_lost_order_answer_is_unknown_and_a_refusal_is_final",
        "src/lib.rs", "let reply = write_result(self.rate.note(result))?;\n        match model::placed(",
        "let reply = self.rate.note(result)?;\n        match model::placed(",
    ),
    (
        "list an open order whose side cannot be read",
        TRANSPORT, HELPER_TEST, "tests::an_order_list_with_an_unreadable_entry_is_refused_whole",
        "src/model.rs", '"sell" => Some(Side::Sell),\n        _ => None,',
        '"sell" => Some(Side::Sell),\n        _ => Some(Side::Buy),',
    ),
]


def run_test(crate, options, function, scratch, flags):
    env = dict(os.environ, CARGO_TARGET_DIR=str(scratch / "target"), CARGO_BUILD_JOBS="2")
    cmd = ["cargo", "test", "--offline", "--locked", *options, *flags, function, "--", "--exact"]
    return subprocess.run(
        cmd, cwd=scratch / crate, env=env, text=True, encoding="utf-8",
        errors="replace", capture_output=True, timeout=180,
    )


def run_case(case, scratch, flags):
    label, crate, options, function, file, before, after = case
    baseline = run_test(crate, options, function, scratch, flags)
    status = re.compile(rf"^test {re.escape(function)} \.\.\. (ok|FAILED)$", re.MULTILINE)
    base_check = status.search(baseline.stdout)
    if baseline.returncode or not base_check or base_check.group(1) != "ok":
        print(f"NO BASELINE {label}\n{(baseline.stdout + baseline.stderr)[-2400:]}", flush=True)
        return False
    path = scratch / crate / file
    original = path.read_bytes()
    source = original.decode("utf-8").replace("\r\n", "\n")
    if source.count(before) != 1:
        print(f"NOT APPLIED {label}", flush=True)
        return False
    try:
        path.write_text(source.replace(before, after, 1), encoding="utf-8", newline="\n")
        mutated = run_test(crate, options, function, scratch, flags)
    finally:
        path.write_bytes(original)
    changed_check = status.search(mutated.stdout)
    if mutated.returncode and changed_check and changed_check.group(1) == "FAILED":
        print(f"caught {label}", flush=True)
        return True
    print(f"MISSED OR COULD NOT RUN {label}\n{(mutated.stdout + mutated.stderr)[-2400:]}", flush=True)
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--cargo-config", action="append", default=[])
    parser.add_argument("--only", nargs="+", type=int, choices=range(1, len(CASES) + 1))
    arguments = parser.parse_args()
    flags = [flag for config in arguments.cargo_config for flag in ("--config", config)]
    selected = [case for idx, case in enumerate(CASES, 1) if not arguments.only or idx in arguments.only]
    parent = arguments.scratch_parent.resolve(strict=True)
    scratch = parent / f"orko-breakages-{uuid4().hex}"
    scratch.mkdir()
    try:
        for crate in (PIPE, TRANSPORT, "paycore/pipe-link", "transport/tor", "tor-bridges"):
            shutil.copytree(SOURCE / crate, scratch / crate, ignore=shutil.ignore_patterns("target", ".git"))
        passed = sum(run_case(case, scratch, flags) for case in selected)
    finally:
        if scratch.resolve(strict=True).parent == parent:
            shutil.rmtree(scratch)
    print(f"mutations detected: {passed}/{len(selected)}", flush=True)
    return int(passed != len(selected))


if __name__ == "__main__":
    raise SystemExit(main())
