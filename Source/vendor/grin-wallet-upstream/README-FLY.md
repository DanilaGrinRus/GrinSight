# Pinned grin-wallet source

Rust source for `libwallet` and `util` comes from upstream commit
`f097811ee953fc81be4e70435d6ef845b6b2e8c9` (v5.5.1). `util/src` is byte for
byte that source. `libwallet/src` differs where the sections below say so.
The parts of upstream that are left out, `config` among them, are in
`REMOVED.md`. `BASE.md` says how to check the folder against upstream;
`local.patch` holds every difference. License is in `LICENSE`.

These functions do not enforce the wallet's own policy. Signing, storage and
broadcast require external controls before exposure.

## Local change: stateless receive

Eight files of `libwallet/src` carry the libwallet part of the patch proposed
upstream for mimblewimble/grin-wallet#844 ("Add opt-in stateless receive"),
applied unmodified:

- `internal/keys.rs`: `stateless_receive_key_id`, `is_stateless_receive_key_id`,
  `output_parent_key_id`
- `internal/selection.rs`, `internal/tx.rs`: recipient output and signature
  built without the wallet database
- `api_impl/foreign.rs`: `receive_tx_stateless`
- `api_impl/types.rs`: `StatelessReceiveConfig`. It is part of the proposal;
  no crate of GrinSight uses it
- `internal/scan.rs`: outputs in the stateless range are filed under their
  account and do not move its child index
- `error.rs`: `ReceiveAmountTooLow`
- `lib.rs`: re-exports

The upstream config switch (`stateless_receive` in `grin-wallet.toml`) is not
vendored: GrinSight does not read that file. Existing functions, including
`receive_tx`, behave as before. If upstream merges the change in a different
form, replace these files with the merged version rather than keeping both.

## Local change: damaged input is refused

- `slatepack/types.rs`: lengths in encrypted metadata are validated, the
  recipient count is checked before the 16-bit field is written, an unsupported
  envelope is an error, and age 0.10 is used
- `slate_versions/ser.rs`: the conversion of exactly 64 bytes to a signature
  cannot fail; the length is checked before it

## Joints of the removed parts

`api_impl/owner.rs`, `api_impl/types.rs`, `error.rs`, `types.rs` and `lib.rs`
mark each place with `// GrinSight: removed here`.
