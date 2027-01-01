# Check a download and the bundled proof

[First steps](HOW_IT_WORKS_EN.md) · [How verification works](PROOFS_EN.md) · [Русский](VERIFY_RU.md)

**GrinSight 0.6.9.** The publisher signs a list of release files. The proof inside GrinSight covers the history of the Grin chain. You can check both without a password, recovery words or a wallet.

## 1. Did you download the expected file?

From the [0.6.9 release](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9), download your package, `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`. Open a terminal in that folder.

| System | Example for one file |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.9-windows-x64-setup.exe` |
| macOS | `shasum -a 256 GrinSight-0.6.9-macos-universal.dmg` |
| Linux | `sha256sum GrinSight-0.6.9-linux-amd64.deb` |
| Android ARM64 (PowerShell) | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.9-android-arm64.apk` |

Substitute the name of the package you downloaded. Compare all 64 characters with the line for **that exact file** in `SHA256SUMS.txt`. Letter case does not matter. If they differ, stop and check that the package and list are from the same release.

## 2. Who signed the list?

A matching checksum alone cannot protect you if the list was replaced too. Check the signature with a public key you trust. Compare the key below with a copy you obtained independently. If you get both the list and the key from one place for the first time, you still rely on that source.

This is the public Ed25519 key from [the v0.6.9 source](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.9/Source/update/src/lib.rs). Save these three lines as plain text in `grinsight-release-ed25519.pem`. Keep the original downloaded list unchanged.

```text
-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEApY5+KVO2xxwM+ifoLQ9hk8GLSe+nj4lIqxPLpcw9AWA=
-----END PUBLIC KEY-----
```

With OpenSSL 3, run

```sh
openssl pkeyutl -verify -pubin -inkey grinsight-release-ed25519.pem -rawin -in SHA256SUMS.txt -sigfile SHA256SUMS.txt.sig
```

Expect `Signature Verified Successfully`. If verification fails, do not run the package. A valid signature on the list still requires checking the package in step 1. The list signature is separate from a Windows or macOS publisher certificate.

<a id="point"></a>
## 3. Can I check ZeroRisk separately?

Yes. The app checks it automatically. To run the verifier yourself, get Rust, Cargo, your platform's build tools and [the v0.6.9 source archive](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.6.9.zip). Extract the archive. Open a terminal at the repository root, **next to the Source directory**. Cargo may download dependencies on the first build.

```sh
cargo run --release --locked --manifest-path Source/chain/base-point/Cargo.toml -- Source/chain/fly-chain/point/base.gszkr
```

The program needs neither a network nor a wallet. The output should begin with

```text
VALID point
program          2cc64eeb287228bee319b6cdc2176ebd2e6c80fbe7cd1d10f2ed0aa277217947
```

Then come the SHA-256 of the file, the height and hash of the block, the total work, and the numbers of kernels and unspent outputs. The `program` line must match in full. A file from somebody else is checked the same way: a receipt of another program cannot stand in for this one.

**What it means.** The history up to this block passed the rules of the program, and its coins balance. **What it does not mean.** The receipt does not say that the block is on the best chain. Compare its hash with a node you trust. The wallet does this itself: it looks for the block on the chain it has checked from its own starting record. It also checks old spends and the maturity of rewards by itself.

Points of earlier versions were made for RISC Zero 3.1.0, whose receipts can be forged. The program answers `REJECTED`, and the wallet does not take them. [Details](RELEASE-0.6.2.md#en).

[Verifier source](../Source/chain/base-point/) · [Assumptions and limits](MATHEMATICS_EN.md)
