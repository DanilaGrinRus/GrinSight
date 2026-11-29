#!/usr/bin/env python3
"""K218, K219 and O82. Run only in a disposable copy with local fixtures."""
import argparse
from header_proofs_probe import run_case

LOOPBACK = ["--features", "test-net", "--test", "blocks"]
OVERLAP = "bodies_wait_for_state_and_all_bulk_requests_share_one_peer_rate"
CASES = [
    (LOOPBACK, (
        "src/node.rs", OVERLAP, "an applied block file opens before the archive is verified",
        "if self.follow.is_none() && self.fetch.as_ref().is_some_and(Fetch::complete) {",
        "if self.follow.is_none() && self.fetch.is_some() {",
    )),
    (["--features", "test-net", "--lib"], (
        "src/follow/buffer.rs", "follow::buffer::tests::buffer_reserves_space_for_the_gap_and_never_exceeds_64_mib",
        "queued bodies can exceed the shared byte budget",
        "added <= MAX_BODY && used.checked_add(added).is_some_and(|total| total <= limit)",
        "added <= MAX_BODY",
    )),
    (LOOPBACK, (
        "src/node.rs", OVERLAP, "concurrent stages no longer share the pacing deadline",
        "gap_ok && outstanding < crate::schedule::PER_PEER",
        "outstanding < crate::schedule::PER_PEER",
    )),
    (["--manifest-path", "../state/Cargo.toml", "--features", "testkit", "--test", "advance"], (
        "../state/src/blocks.rs", "receipts_and_sequential_validation_agree_on_damaged_bodies",
        "a body receives a receipt without checking its proofs",
        "block.validate(&previous.total_kernel_offset).map_err(|_| Rejected::Body)?;",
        "// Independent consensus checks deliberately omitted by the mutation.",
    )),
    (["--features", "test-net", "--test", "state"], (
        "src/node.rs", "referred_peer_supplies_state_without_influencing_the_verified_tip",
        "a bulk referral's advertised work changes the wallet's caught-up verdict",
        "self.links.iter().filter(|link| !link.bulk_only)",
        "self.links.iter().filter(|_| true)",
    )),
    (["--lib"], (
        "src/node/phases.rs",
        "node::phases::tests::phase_samples_keep_the_first_observation_including_zero_network_bytes",
        "a first local milestone with zero received bytes is lost",
        "if reached && slot.is_none() {",
        "if bytes != 0 && reached && slot.is_none() {",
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
