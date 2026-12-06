#!/usr/bin/env python3
"""Regressions in optional export and resilience of genesis verification."""

import argparse

from header_proofs_probe import run_case


CASES = [
    (["--features", "test-net", "--test", "blocks"], (
        "src/bootstrap.rs", "autonomous_genesis_export_failure_retains_replay_until_a_verified_retry",
        "a GSHP1 write failure again prevents committing the verified local history",
        "if self.saved.is_none() {\n            transfer::stage_origin(&self.history.dir, &self.record)?;",
        """if self.saved.is_none() {
            // Deliberately make creating the export directory a prerequisite.
            fs::create_dir_all(self.history.root.join("history-exports"))?;
            transfer::stage_origin(&self.history.dir, &self.record)?;""",
    )),
    (["--lib"], (
        "src/bootstrap/export.rs", "bootstrap::tests::transfer_remains_sampled_after_one_and_two_archive_rotations",
        "packing again requires the current compact anchor",
        "if !in_tail && !proof::includes_tracked(&active, &point.anchor) { continue; }",
        "if point.hash() != active.hash() { continue; }",
    )),
    (["--lib"], (
        "src/bootstrap/transfer.rs", "bootstrap::transfer::tests::directory_barrier_precedes_retirement_even_when_it_fails",
        "the verified index is removed before the publication-directory durability barrier",
        "durable()?;\n    compact::unlink_file(&dir.join(LOG))?;\n    retire_prefix(dir)",
        "compact::unlink_file(&dir.join(LOG))?;\n    retire_prefix(dir)?;\n    durable()",
    )),
    (["--manifest-path", "../headers/Cargo.toml", "--lib"], (
        "../headers/src/proof/stream.rs",
        "proof::stream::tests::streamed_gshp1_is_byte_identical_on_real_pre_fork_history",
        "streaming changes one byte of the first sampled header path",
        """let place = header_tree
            .place(height, size, &peaks)
            .ok_or_else(|| invalid("missing sampled leaf path in header index"))?;""",
        """let mut place = header_tree
            .place(height, size, &peaks)
            .ok_or_else(|| invalid("missing sampled leaf path in header index"))?;
        if answers.is_empty() {
            if let Some(first) = place.path.first_mut() {
                let mut bytes = first.to_vec();
                if let Some(byte) = bytes.first_mut() { *byte ^= 1; }
                *first = Hash::from_vec(&bytes);
            }
        }""",
    )),
    (["--lib"], (
        "src/bootstrap/space.rs",
        "bootstrap::space::tests::space_gate_pauses_before_first_write_and_during_a_large_history",
        "genesis starts and continues despite insufficient free space",
        "if !available.is_some_and(|free| free < bytes) {",
        "if true {",
    )),
    (["--lib"], (
        "src/bootstrap/power.rs", "bootstrap::power::tests::active_scope_releases_lease_on_pause_or_drop",
        "the verifier no longer releases its sleep request when it pauses",
        "if self.active == active {",
        "if self.active == active || !active {",
    )),
    (["--manifest-path", "../../paycore/host/Cargo.toml", "--features", "test-chain", "--test", "host"], (
        "../../paycore/host/src/session/previous_chain.rs",
        "previous_chain_cleanup_is_scoped_to_the_unlocked_instance",
        "cleaning previous chain data also removes an archive belonging to another profile",
        """pub(crate) fn delete(profile: &Path, instance: &[u8; 16]) -> io::Result<()> {
    let found = archives(profile, instance)?;""",
        """pub(crate) fn delete(profile: &Path, instance: &[u8; 16]) -> io::Result<()> {
    let mut found = archives(profile, instance)?;
    found.extend(archives(profile, &[0; 16])?);""",
    )),
    (["--lib"], (
        "src/bootstrap/progress.rs",
        "bootstrap::progress::tests::unknown_height_and_stalls_do_not_make_a_remaining_time",
        "a peer height behind local verification still produces a progress forecast",
        "let target = target.filter(|height| *height >= verified);",
        "let target = target;",
    )),
    (["--manifest-path", "../headers/Cargo.toml", "--test", "genesis"], (
        "../headers/src/genesis/batch.rs",
        "prechecked_batch_rejects_first_bad_pow_and_keeps_the_same_prefix",
        "the genesis precheck accepts an unchecked proof",
        "item.result = rules::check_any_era(item.header);",
        "item.result = Ok(());",
    )),
    (["--lib"], (
        "src/bootstrap/prefetch.rs",
        "bootstrap::prefetch::tests::wrong_endpoint_is_never_consumed_and_a_closed_later_range_survives_pause",
        "a hinted span is consumed without matching the expected endpoint hash",
        "if token.hash == job.span.to.hash {",
        "if true {",
    )),
    (["--lib"], (
        "src/bootstrap/prefetch.rs",
        "bootstrap::prefetch::tests::outstanding_ranges_share_one_strict_byte_limit",
        "parallel prefetch can exceed its shared byte limit",
        "used.checked_add(bytes).filter(|&next| next <= self.limit)",
        "used.checked_add(bytes)",
    )),
    (["--lib"], (
        "src/bootstrap/peers.rs",
        "bootstrap::peers::tests::genesis_locator_includes_a_recent_common_ancestor",
        "the genesis locator only contains the current tip",
        "    let limit = usize::try_from(grin_p2p::MAX_LOCATORS).unwrap_or_default();",
        "    if let Some(tip) = tail.back() { return vec![hash_bytes(tip)]; }\n"
        "    let limit = usize::try_from(grin_p2p::MAX_LOCATORS).unwrap_or_default();",
    )),
    (["--lib"], (
        "src/bootstrap/peers.rs",
        "bootstrap::peers::tests::three_nineteen_second_batches_move_the_slow_source_behind_its_alternative",
        "three slow batches do not move a peer behind another candidate",
        "        result.sort_by_key(|addr| self.rates.rank(*addr));",
        "        // Ignore the observed order.",
    )),
]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    args = parser.parse_args()
    passed = sum(run_case(case, check_anchors=args.check_anchors, cargo_args=options)
                 for options, case in CASES)
    message = "anchors found" if args.check_anchors else "breakages caught"
    print(f"{message}: {passed}/{len(CASES)}", flush=True)
    raise SystemExit(int(passed != len(CASES)))
