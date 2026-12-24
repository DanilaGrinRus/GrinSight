# Parts of grin-wallet left out here

For reviewers. This folder is grin-wallet v5.5.1 without the parts below
(owner's decision, 24 December 2026). `REMOVED.txt` holds the same list for
the check script.

| Part | Lines | What it did | Why it is not here |
|---|---:|---|---|
| `libwallet/src/mwixnet` | 1549 | requests to the MWixnet mixer | GrinSight never made such requests. It is cryptography that nobody calls and that would still have to be audited |
| `config` | about 1700 | reads `grin-wallet.toml` | GrinSight has its own settings and does not read that file. It also brought in `toml`, `toml_edit` and `dirs` |
| `libwallet/tests` | about 620 | upstream's own tests | not compiled by GrinSight; they can be run on the upstream source |

Joints changed because of this, each marked `// GrinSight: removed here`:

- `libwallet/src/api_impl/owner.rs`: `create_mwixnet_req` and its imports;
- `libwallet/src/api_impl/types.rs`: re-export of the mwixnet types;
- `libwallet/src/error.rs`: conversion from a config error;
- `libwallet/src/types.rs`: `WalletLCProvider::create_config`, which writes that
  settings file;
- `libwallet/src/lib.rs`, `libwallet/Cargo.toml`, `Cargo.toml`: declarations and
  the dependencies `chacha20`, `hmac` and `grin_wallet_config`.

## Kept although the program does not call it

`api_impl/owner.rs`, `api_impl/foreign.rs`, `backend.rs` and `internal/*` look
unused in the product. They are the second party of the payments in
`paycore/wallet/tests/core.rs`: a real grin-wallet that sends to GrinSight,
receives from it and checks its signatures. Without them compatibility with
other Grin wallets would only be claimed, not tested.

## Check and restore

    tools-audit/check-vendor-grin-wallet.sh /path/to/grin-wallet

takes upstream commit `f097811e`, removes the parts of `REMOVED.txt`, applies
`local.patch` and compares the result with this folder byte for byte. A part
comes back by copying it from that commit, deleting its line in `REMOVED.txt`
and taking its joints out of `local.patch`.
