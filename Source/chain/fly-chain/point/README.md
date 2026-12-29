# The built-in point of the chain

A release has two files here:

- `base.gszkr` — one receipt of `balance_root` for the headers, kernels, outputs and their balance;
- `base.gszkr.sha256` — its SHA-256, 64 lowercase hexadecimal digits.

`build.rs` compares them and builds the file into the program. Without the files a development build works, but a wallet on Mainnet is not ready until a point is brought. With `GRINSIGHT_RELEASE_SOURCE_TREE` set, a build without them stops.

The SHA-256 says that the file is the intended one, not that it is a point. Two
files of the maker have the same name, and only the one from `balanced-set` is
taken. Before a release both of these must pass on the very tree that is built:

    cargo run --release --locked --manifest-path Source/chain/base-point/Cargo.toml -- Source/chain/fly-chain/point/base.gszkr
    cargo test --locked -p fly-chain --lib node::base::tests::the_built_in_point_passes
