#!/usr/bin/env python3
"""Package 13 regressions and contained local mutations.

Dynamic mutations use a disposable checkout. Spending-route regressions run
against the real guards with synthetic wallets. No weakened payment signer is
built for those checks.
"""

import argparse
from pathlib import Path
import subprocess

from mut81 import run_case


SOURCE = Path(__file__).resolve().parents[1]
CHAIN = "chain/fly-chain"
STATE = "chain/state"
WALLET = "paycore/wallet"
BRIDGE = "paycore/bridge"

MATURITY = (STATE, ["--features", "testkit", "--test", "advance"],
            "missing_coinbase_maturity_keeps_live_state_and_saved_blocks_untouched")
ARCHIVE = (CHAIN, ["--features", "test-net", "--test", "state"],
           "state_waits_for_coinbase_maturity_context_with_a_fresh_point")
CLASSIFY = (CHAIN, ["--features", "test-net", "--test", "blocks"],
            "missing_local_maturity_stops_body_application_without_blaming_its_source")
MANUAL = (BRIDGE, ["--features", "stub", "--test", "delivery"],
          "manual_signing_waits_without_arming_and_only_the_owner_resumes")
INPUTS = (WALLET, ["--test", "old"],
          "a_reorg_can_make_a_reserved_coinbase_immature_before_the_first_signature")
BASIS = (BRIDGE, ["--lib"], "ports::tests::preliminary_state_cannot_supply_a_signing_tip")
INVOICE = (BRIDGE, ["--features", "stub", "--test", "delivery"],
           "invoice_payer_waits_for_the_selected_tip_and_receiving_needs_no_selection")
RESTART = (CHAIN, ["--lib"],
           "state::assembly_tests::output_assembly_restarts_from_a_clean_file_and_prefers_another_peer")
CAP = (CHAIN, ["--lib"],
       "state::assembly_tests::the_third_output_assembly_mismatch_stays_stopped_after_reopen")

REGRESSIONS = [
    (1, "unknown maturity leaves the applied state unchanged", MATURITY),
    (2, "a verified history that is too short waits for another archive", ARCHIVE),
    (3, "missing local context does not cause a peer penalty", CLASSIFY),
    (4, "manual finalization waits on the selected chain", MANUAL),
    (5, "held finalization follows the same path", MANUAL),
    (6, "recheck at nonce use", MANUAL),
    (7, "check input maturity before the first signature", INPUTS),
    (8, "preliminary verification does not authorize spending", BASIS),
    (9, "retry assembly after a whole-output mismatch", RESTART),
    (10, "old segments disappear before the restart", RESTART),
    (11, "three failed attempts stop collection, including after reopen", CAP),
    (12, "invoice payment checks the selected tip before signing", INVOICE),
    (13, "receiving signatures continue under their original rules", INVOICE),
]

PREDICATE = "        self.signing_block.or(match self.state {"
RESET = "                let attempts = attempts.clone();\n                self.truncate()?;\n                retry::commit(&self.dir)?;"
FINALIZE_RECEIPT = "                let fin = self.core.invoice_finalize(&id, &i2)?;"
ASSEMBLY = "            Err(AddError::Refused(Refused::OutputAssembly)) => self.restart_assembly(),"
LIMIT = "        self.fault = store.assembly_failures().len() >= ARCHIVE_ATTEMPTS;"

MUTATIONS = [
    (8, BASIS, "forget preliminary state on the pure authorization predicate", [
        ("paycore/bridge/src/ports.rs", PREDICATE,
         "        #[cfg(test)]\n"
         "        if matches!(self.signing_block, Some(SigningWait::Preliminary)) { return None; }\n"
         + PREDICATE),
    ]),
    (9, RESTART, "stop after the first simulated consistency failure", [
        ("chain/fly-chain/src/state.rs", ASSEMBLY,
         "            #[cfg(test)]\n"
         "            Err(AddError::Refused(Refused::OutputAssembly)) => Took::Fault,\n"
         + ASSEMBLY),
    ]),
    (10, RESTART, "keep previous segments when restarting the synthetic archive", [
        ("chain/state/src/store.rs", RESET,
         "                let attempts = attempts.clone();\n"
         "                #[cfg(not(feature = \"testkit\"))]\n"
         "                self.truncate()?;\n"
         "                retry::commit(&self.dir)?;"),
    ]),
    (11, CAP, "allow the synthetic collector to continue after its third mismatch", [
        ("chain/fly-chain/src/state.rs", LIMIT,
         "        self.fault = !cfg!(test) && store.assembly_failures().len() >= ARCHIVE_ATTEMPTS;"),
    ]),
    (13, INVOICE, "require the spending authorization for an incoming invoice reply", [
        ("paycore/bridge/src/lib.rs", FINALIZE_RECEIPT,
         "                #[cfg(feature = \"stub\")]\n"
         "                self.require_signing_tip()?;\n"
         + FINALIZE_RECEIPT),
    ]),
]


def targeted_test(test):
    crate, options, name = test
    command = ["cargo", "test", "--offline", "--locked", "--release",
               *options, name, "--", "--exact"]
    print(f"{crate}: {name}", flush=True)
    result = subprocess.run(command, cwd=SOURCE / crate, text=True,
                            encoding="utf-8", errors="replace", capture_output=True,
                            timeout=1800)
    if result.returncode or f"test {name} ... ok" not in result.stdout:
        print(result.stdout + result.stderr, flush=True)
        return False
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    parser.add_argument("--regressions", action="store_true")
    parser.add_argument("--only", nargs="+", type=int, choices=range(1, 14))
    args = parser.parse_args()

    if args.regressions:
        tested = {}
        accepted = 0
        selected = [(number, name, test) for number, name, test in REGRESSIONS
                    if not args.only or number in args.only]
        for number, name, test in selected:
            key = (test[0], tuple(test[1]), test[2])
            if key not in tested:
                tested[key] = targeted_test(test)
            ok = tested[key]
            accepted += int(ok)
            print(f"{'passed' if ok else 'failed'} {number}. {name}", flush=True)
        print(f"regressions: {accepted}/{len(selected)}", flush=True)
        return int(accepted != len(selected))

    cases = [(test, f"{number}. {name}", edits) for number, test, name, edits in MUTATIONS
             if not args.only or number in args.only]
    if not cases:
        parser.error("use --regressions for the requested protected case")
    accepted = sum(run_case(*case, args.check_anchors) for case in cases)
    what = "anchors found" if args.check_anchors else "contained mutations caught"
    print(f"{what}: {accepted}/{len(cases)}", flush=True)
    return int(accepted != len(cases))


if __name__ == "__main__":
    raise SystemExit(main())
