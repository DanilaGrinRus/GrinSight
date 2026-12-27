# Check a download and the bundled proof

[First steps](HOW_IT_WORKS_EN.md) · [How verification works](PROOFS_EN.md) · [Русский](VERIFY_RU.md)

**GrinSight 0.6.5T.** The publisher signs a list of release files. The proof inside GrinSight covers Grin header history. You can check both without a password, recovery words or a wallet.

## 1. Did you download the expected file?

From the [0.6.5T release](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T), download your package, `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`. Open a terminal in that folder.

| System | Example for one file |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.5T-windows-x64-setup.exe` |
| macOS | `shasum -a 256 GrinSight-0.6.5-macos-arm64.dmg` |
| Linux | `sha256sum GrinSight-0.6.5T-linux-amd64.deb` |
| Android ARM64 (PowerShell) | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.5T-android-arm64.apk` |

The Mac version is still 0.6.5. Take its package, checksum list and signature from the [0.6.5 release](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5).

Substitute the name of the package you downloaded. Compare all 64 characters with the line for **that exact file** in `SHA256SUMS.txt`. Letter case does not matter. If they differ, stop and check that the package and list are from the same release.

## 2. Who signed the list?

A matching checksum alone cannot protect you if the list was replaced too. Check the signature with a public key you trust. Compare the key below with a copy you obtained independently. If you get both the list and the key from one place for the first time, you still rely on that source.

This is the public Ed25519 key from [the v0.6.5T source](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5T/Source/update/src/lib.rs). Save these three lines as plain text in `grinsight-release-ed25519.pem`. Keep the original downloaded list unchanged.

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

Yes. The app checks it automatically. To run the verifier yourself, get Rust, Cargo, your platform's build tools and [the v0.6.5T source archive](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.6.5T.zip). Extract the archive. Open a terminal at the repository root, **next to the Source directory**. Cargo may download dependencies on the first build.

```sh
cargo run --locked --manifest-path Source/chain/history-verify/Cargo.toml -- Source/chain/fly-chain/src/node/GrinSight-Mainnet-4149868.gsz
```

Use this program only on the file from the release. Because of a flaw in RISC Zero 3.1.0, VALID for somebody else's file proves nothing. [Details](RELEASE-0.6.2.md#en).

The output should begin with

```text
VALID point (receipt + context)
image_id            1c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9fb9013e3d54cd1da7
height              4149868
header_hash         0002ffdfdaa5798397117efe944ec90325cbe38b6ef62806868ccf02bea6ec1f
```

This checks the receipt and the data needed to continue checking headers. Height 4,149,868 is the endpoint of this file and stays the same. The wallet separately checks the current tip, the network state and your outputs.

[Verifier source](../Source/chain/history-verify/) · [Assumptions and limits](MATHEMATICS_EN.md)
