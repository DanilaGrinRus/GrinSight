#!/usr/bin/env python3
"""Checkpoint and transfer regressions for package 10. Use a disposable checkout."""
import argparse

from header_proofs_probe import run_case


LIB = ["--features", "test-net", "--lib"]
INDEX = "src/bootstrap/index.rs"
BOOTSTRAP = "src/bootstrap.rs"
SNAPSHOT = "src/bootstrap/snapshot.rs"
CASES = [
    (LIB, (
        "src/bootstrap/transfer/runs.rs", "bootstrap::transfer::runs::tests::a_different_hash_cannot_be_kept_in_a_historical_reply",
        "a sample reply can include a header that differs from the verified index",
        "|| !export::indexed(self.index.at(expected)?).matches(expected, &header)",
        "|| header.height != expected",
    )),
    (LIB, (
        INDEX, "bootstrap::index::tests::index_detects_wrong_network_corruption_and_valid_snapshot_with_wrong_prefix",
        "a snapshot does not have to name the committed prefix digest",
        "if commit.end != expected.end || commit.digest != expected.digest {",
        "if commit.end != expected.end {",
    )),
    (LIB, (
        INDEX, "bootstrap::index::tests::index_reopens_and_truncates_only_after_accepting_the_snapshot",
        "the uncommitted tail is left behind",
        "file.set_len(end)?;",
        "let _ = end;",
    )),
    (LIB, (
        "src/bootstrap/migration.rs", "bootstrap::tests::legacy_journal_is_removed_only_after_the_reopened_index_matches",
        "the legacy journal is removed before verification and migration",
        "let mut reader = BufReader::with_capacity(1 << 20, file);",
        "drop(file);\n    compact::unlink_file(&path)?;\n    return Ok(());\n    let file = File::open(&path)?;\n    let mut reader = BufReader::with_capacity(1 << 20, file);",
    )),
    (LIB, (
        SNAPSHOT, "bootstrap::tests::index_resume_keeps_the_same_frontier_and_can_check_the_next_header",
        "opening a saved verifier invokes PoW again",
        "checkpoint::read_local_anchor(&raw, net)",
        "checkpoint::check(&raw, net)",
    )),
    (LIB, (
        BOOTSTRAP, "bootstrap::tests::mismatched_verifier_is_archived_and_restarts_from_genesis",
        "a mismatching snapshot does not restart from genesis",
        "prefix::restart(dir)?;",
        "return Ok((index::Index::open(&prefix::prefix_dir(dir)?, net, snapshot::entry(data.verifier.tip()))?.ok_or(error)?.0, data));",
    )),
]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-anchors", action="store_true")
    args = parser.parse_args()
    caught = sum(run_case(case, check_anchors=args.check_anchors, cargo_args=options)
                 for options, case in CASES)
    print(f'{"anchors found" if args.check_anchors else "breakages caught"}: {caught}/{len(CASES)}', flush=True)
    raise SystemExit(int(caught != len(CASES)))
