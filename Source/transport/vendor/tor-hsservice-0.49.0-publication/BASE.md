# GrinSight descriptor publication

Crates.io tor-hsservice 0.49.0, SHA-256
0cfbd1aa7939e12a7dc56b6eefc1e44444de1f0bdf1a5fbd2eb897e4286733c9.
Cargo.lock belongs to the consuming workspace. The original notices remain.

Report provisional reachability after the current descriptors have been
accepted by a majority of the assigned directories in both periods. Keep
all upload tasks, retries and introduction-point checks. Ignore results from
replaced batches. Skip clean periods individually. Count elapsed time toward
the existing rate limit. See docs/adr/ADR-056-listener-latency.ru.md.

Verify from Source with
`tools-audit/check-vendor-crate.sh tor-hsservice-0.49.0-publication tor-hsservice-0.49.0.crate`.
