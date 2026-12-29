# The built-in point of the chain

A release has two files here:

- `base.gszkr` — one receipt of `balance_root` for the headers, kernels, outputs and their balance;
- `base.gszkr.sha256` — its SHA-256, 64 lowercase hexadecimal digits.

`build.rs` compares them and builds the file into the program. Without the files a development build works, but a wallet on Mainnet is not ready until a point is brought. With `GRINSIGHT_RELEASE_SOURCE_TREE` set, a build without them stops.

The test `the_built_in_point_passes` opens the file as a wallet does. Neither the file nor its SHA-256 replaces that check.
