#!/usr/bin/env python3
"""Package 12 unit-test mutations. Run in a disposable checkout."""

import argparse

from mut81 import run_case


HEADER = ("chain/headers", ["--lib", "--features", "history-proof"])
PREFIX = (*HEADER, "proof::an_unrelated_prefix_root_is_refused_for_a_sample_and_last_header")
FRONTIER = (*HEADER, "peaks::tests::prefix_from_each_small_mmr_and_near_large_powers_of_two")
BOUND = (*HEADER, "proof::sampling_assumptions_tests::the_work_bound_rounds_down_and_changes_with_the_sample_count")
VERIFIER = (*HEADER, "proof::stream::tests::verifier_propagates_each_prefix_refusal")
COMPARE = "    if frontier.root() != header.prev_root {"
FROM_PARTS = "        Self::from_parts(target, hashes)"
CALCULATION = "    (exponent.exp2() * 10_000.0).floor().to_string().parse().ok()"


def skip_comparison(role):
    return [
        ("chain/headers/src/proof.rs", COMPARE,
         "    #[cfg(test)]\n"
         f"    if matches!(refusal, {role}) {{\n"
         "        return Ok(());\n"
         "    }\n"
         + COMPARE),
    ]


def skip_test_call(call):
    return [("chain/headers/src/proof.rs", call, f"    #[cfg(not(test))]\n{call}")]


CASES = [
    (PREFIX, "1. compare the sample root", skip_comparison("Refused::Sample(_, Why::Root)")),
    (PREFIX, "2. compare the root of the last header", skip_comparison("Refused::LastRoot")),
    (FRONTIER, "3. exclude the target leaf", [
        ("chain/headers/src/peaks.rs", FROM_PARTS,
         "        #[cfg(test)]\n"
         "        let target = target.saturating_add(1);\n"
         + FROM_PARTS),
    ]),
    (FRONTIER, "4. preserve frontier order", [
        ("chain/headers/src/peaks.rs", FROM_PARTS,
         "        #[cfg(test)]\n"
         "        hashes.reverse();\n"
         + FROM_PARTS),
    ]),
    (BOUND, "10. derive the work estimate from the sample count", [
        ("chain/headers/src/proof.rs", CALCULATION,
         "    #[cfg(test)]\n"
         "    let exponent = -f64::from(SEED_TRIALS_LOG2.saturating_add(INVERSE_FAILURE_PROBABILITY_LOG2))\n"
         "        / f64::from(420);\n"
         + CALCULATION),
    ]),
    (VERIFIER, "11. invoke the sample root check in the verifier", skip_test_call(
        "        check_prefix(point.height, header, &answer.place, no(Why::Root))?;")),
    (VERIFIER, "12. invoke the last header root check in the verifier", skip_test_call(
        "    check_prefix(point.height, last, &proof.last_place, Refused::LastRoot)?;")),
]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    args = parser.parse_args()
    caught = sum(run_case(*case, args.check_anchors) for case in CASES)
    label = "anchors found" if args.check_anchors else "unit-test mutations caught"
    print(f"{label}: {caught}/{len(CASES)}", flush=True)
    raise SystemExit(int(caught != len(CASES)))
