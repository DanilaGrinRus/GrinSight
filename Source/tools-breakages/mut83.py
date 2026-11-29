#!/usr/bin/env python3
"""Package 11 regressions. Run mutations in a disposable checkout."""

import argparse
from mut81 import run_case


HOST = ("paycore/host", ["--features", "test-chain", "--test", "host",
                        "--config", "profile.release.package.fly-paycore-host.opt-level=0"])
CHAIN = ("chain/fly-chain", ["--features", "test-net", "--lib",
                           "--config", "profile.release.package.fly-chain.opt-level=0"])
RECOVERY = "paycore/host/src/session/creation.rs"
SESSION = "paycore/host/src/session.rs"
LEGACY_LOCK = (*HOST, "profile_recovery::legacy_writer_blocks_password_deletion_and_guard_recovery_without_writes")
KILL = (*HOST, "profile_recovery::a_kill_at_each_creation_stage_leaves_only_a_published_profile_or_no_attempt")

CASES = [
    ("host", LEGACY_LOCK, "change password skips the old journal lock", [
        ("paycore/host/src/lib.rs", "let _journal_lock = if self.runner.is_none() {",
         "let _journal_lock = if false && self.runner.is_none() {"),
    ]),
    ("host", LEGACY_LOCK, "guard is opened before acquiring the old journal lock", [
        (SESSION,
         "let locked = lock_existing_journal(places, &secrets.instance)?;\n    let (guard, guard_key) = guard(places, secrets, reset_guard)?;",
         "let (guard, guard_key) = guard(places, secrets, reset_guard)?;\n    let locked = lock_existing_journal(places, &secrets.instance)?;"),
    ]),
    ("host", LEGACY_LOCK, "profile files are removed before both locks", [
        (SESSION, "    let _journal_lock = journal_lock(&journal)?;\n    let guard = guard_path",
         "    let guard = guard_path"),
        (SESSION, "    remove_wallet_dir(&journal).map_err(crate::profile_io)?;",
         "    let _journal_lock = journal_lock(&journal)?;\n    remove_wallet_dir(&journal).map_err(crate::profile_io)?;"),
    ]),
    ("host", KILL, "recovery removes a directory not owned by the marked attempt", [
        (RECOVERY, "if !published {\n        for target in &paths.targets {",
         "if !published {\n        remove_owned_dir(&places.profile.join(\"wallet-00112233445566778899aabbccddeeff\"))?;\n        for target in &paths.targets {"),
    ]),
    ("host", (*HOST, "profile_recovery::startup_leaves_another_hosts_live_creation_alone"),
     "recovery ignores the active creator lease", [
        (RECOVERY,
         "    let _lease = match Lease::acquire(&places.profile) {",
         "    let _lease = match Ok::<(), ProfileError>(()) {"),
    ]),
    ("host", KILL, "creation removes the marker before publishing the vault", [
        (RECOVERY, "        self.owned_dirs.push(path.clone());",
         "        remove_file(&self.paths.marker)?;\n        self.owned_dirs.push(path.clone());"),
    ]),
    ("chain", (*CHAIN, "bootstrap::tests::genesis_rotation_keeps_headers_for_immature_coinbase_rejection"),
     "rotation loses the coinbase maturity header", [
        ("chain/fly-chain/src/bootstrap.rs", "let target = crate::node::maturity_floor(archive_height(chain.tip().height));",
         "let target = archive_height(chain.tip().height);"),
    ]),
    # K242 replaces the applied-with-gap behavior. Its regression is in mut85 case 1.
    ("chain", ("chain/fly-chain", ["--features", "test-net", "--test", "old",
                                "--config", "profile.release.package.fly-chain.opt-level=0"],
               "a_historical_kernel_in_a_wrong_root_is_rejected"),
     "historical kernel segment bypasses the archive root", [
        ("chain/fly-chain/src/node/kernel_history.rs",
         "    segment\n        .validate(header.kernel_mmr_size, None, header.kernel_root)\n        .is_ok()", "    true"),
    ]),
    ("chain", (*CHAIN, "node::kernel_history::tests::historical_kernel_never_requests_outside_the_range_or_without_consent"),
     "historical kernel requests beyond the permitted segment interval", [
        ("chain/fly-chain/src/node/kernel_history.rs",
         "let end = index.saturating_add(AHEAD.saturating_sub(1)).min(last);",
         "let end = index.saturating_add(AHEAD.saturating_sub(1));"),
    ]),
    ("chain", ("chain/fly-chain", ["--features", "test-net", "--test", "blocks",
                                "--config", "profile.release.package.fly-chain.opt-level=0"],
               "nrd_block_passes_the_real_peer_decoder_and_body_worker"),
     "the peer reader decodes kernels before the NRD default is initialized", [
        ("chain/fly-chain/src/lib.rs", "    grin_core::global::init_global_nrd_enabled(net != Net::Main);", ""),
    ]),
    ("chain", (*CHAIN, "follow::buffer::tests::body_workers_follow_nrd_rules_independently_per_network"),
     "body worker enables NRD on Mainnet and disables it on Testnet", [
        ("chain/headers/src/lib.rs", "global::set_local_nrd_enabled(self != Self::Main);",
         "global::set_local_nrd_enabled(self != Self::Test);"),
    ]),
]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    parser.add_argument("--group", choices=("host", "chain"))
    args = parser.parse_args()
    cases = [(test, name, edits) for group, test, name, edits in CASES
             if args.group in (None, group)]
    passed = sum(run_case(*case, args.check_anchors) for case in cases)
    label = "anchors found" if args.check_anchors else "breakages caught"
    print(f"{label}: {passed}/{len(cases)}", flush=True)
    raise SystemExit(int(passed != len(cases)))
