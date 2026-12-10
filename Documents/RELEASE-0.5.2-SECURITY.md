# GrinSight 0.5.2 · dependency security check

This is a local engineering check of the 0.5.2 release, made by the builder. It is not an audit: an independent human cryptographic review is still open. The earlier review of 0.4.7A stays as it was, as the record of that release: [RELEASE-0.4.7A-SECURITY.md](archive/RELEASE-0.4.7A-SECURITY.md).

## What was compared

On 6 December 2026 the lockfiles of the seven Rust programs that ship in the 0.5.2 packages were compared with the [RustSec advisory database at 7720381](https://github.com/rustsec/advisory-db/tree/7720381) (5 December 2026):

| Program | Lockfile |
| --- | --- |
| window | `Source/ui/app/Cargo.lock` |
| wallet process | `Source/paycore/host/Cargo.lock` |
| chain process | `Source/chain/fly-chain/Cargo.lock` |
| mailbox (Nostr) | `Source/transport/mailbox-nostr/Cargo.lock` |
| Tor address service | `Source/onion/Cargo.lock` |
| board (module, off by default) | `Source/transport/board-nostr/Cargo.lock` |
| exchange (module, off by default) | `Source/transport/exchange-orkoswap/Cargo.lock` |

The inventory covered 1,181 distinct name/version/source tuples. It matched 14 vulnerability advisories, 2 soundness advisories and 19 maintenance notices. A lockfile can list crates that a particular executable does not contain, so these counts are advisory matches, not proofs of exploitability or of safety. The Tor pluggable transport `lyrebird` is a Go program and is not covered by this check.

## Findings

| Component in the lockfiles | Where | Finding |
| --- | --- | --- |
| `curve25519-dalek` 3.2.0, 4.1.3, 5.0.0 — RUSTSEC-2026-0620, arithmetic bug in the AVX-512 backend (new since 0.4.7A) | wallet process; 5.0.0 also in the chain, mailbox, address, board and exchange programs | **Not applicable to these builds.** The affected backend is used only when it is switched on at build time (nightly `simd_backend` for 3.x, nightly for 4.x, `curve25519_dalek_backend="avx512"` or `target_feature=+avx512ifma,+avx512vl` / `target-cpu=native` for 5.0.0). The 0.5.2 packages are built on stable Rust; the repository's Cargo configurations set no such flag, and the release scripts add only linking flags (`+crt-static` on Windows, a library path for Android). |
| `curve25519-dalek 3.2.0` — RUSTSEC-2024-0344, timing; `crypto-bigint 0.5.5` — RUSTSEC-2026-0387, timing | wallet process; `crypto-bigint` in every program but the window | **Open**, as in 0.4.7A. The older X25519 dependency belongs to the Slatepack encryption stack. Whether the affected scalar operation is reached with secret input has not been established. |
| `zip 0.5.13` — five advisories about extraction | chain and wallet processes | **Open, not reached as far as known.** In the 0.4.7A review the chain adapter refused the legacy txhashset archive path; chain state comes from PIBD segments. This was not traced again for 0.5.2. |
| `rsa 0.9.10` — RUSTSEC-2023-0071, timing; `libsqlite3-sys 0.38.2` — RUSTSEC-2026-0459; `url 2.5.8` — RUSTSEC-2026-0592 | the Tor stack of the chain, address, mailbox, board and exchange programs; `url` also in the wallet process | **Open**, pinned transitive dependencies of the Tor client. No direct `Url::origin()` call is known in GrinSight's own code; an indirect call is not ruled out. |
| `tracing-subscriber 0.2.25` — RUSTSEC-2025-0055, ANSI escapes in logged input (new in the list) | chain process | **Open, low.** It concerns logs written to a terminal; reachability with input from peers has not been traced. |
| `lru 0.16.4`, `rand 0.7.3` — soundness | board and mailbox; wallet process | **Open**, as in 0.4.7A. |

The 19 maintenance notices name crates without a maintainer (for example `bincode`, `paste`, `proc-macro-error`, `memmap`); none of them is a known vulnerability.

## Repeating the check

With Python 3.11+ and a checkout of the advisory database, build a JSON list of the packages of the seven lockfiles (`{"packages": [{"name", "version", "source", "locks"}], "locks": [...]}`) and run:

```text
python Source/tools-audit/rustsec_check.py PATH_TO_ADVISORY_DB packages.json
```

## Scope and limits

This check looks at dependencies only. It does not review GrinSight's own code, the ZeroRisk guest program or the build machines. Existing user Mainnet profiles and funds were not used. It gives no guarantee against a compromised device or a rollback of its whole storage.
