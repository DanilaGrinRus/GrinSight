<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a> · <a href="https://x.com/GrinSightWallet">X</a> · <a href="https://www.youtube.com/@GSWMC">YouTube</a></p>

<p align="center"><img src="site/app-mark.png" width="96" height="96" alt="GrinSight"></p>

# GrinSight 0.6.9

A **Grin** wallet for Windows, macOS, Linux and Android. Receive GRIN at your address, pay a contact or exchange payment messages manually. You can use the wallet without installing a separate full node.

[Download 0.6.9](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9) · [First steps](Documents/HOW_IT_WORKS_EN.md) · [Check your download](Documents/VERIFY_EN.md) · [All documents](Documents/README.md)

<p align="center">
  <picture>
    <source media="(max-width: 600px)" srcset="site/shot-phone-en.jpg">
    <img src="site/shot-flow-en.jpg" width="620" alt="GrinSight 0.6.9 showing a balance, a payment request and recent transactions on Testnet">
  </picture>
</p>
<p align="center">
  <a href="site/shot-flow-en.jpg">Desktop</a> ·
  <a href="site/shot-main-en.jpg">How to send GRIN</a> ·
  <a href="site/shot-phone-en.jpg">Android</a>
  <br><em>Screenshots use sample Testnet data.</em>
</p>

## What would you like to do?

| Task | Where to start |
| --- | --- |
| Restore a wallet | [Restoring and finding old coins](Documents/HOW_IT_WORKS_EN.md#recovery). Check the profile and network, then wait for the scan to finish. |
| Receive GRIN or check a payment | [Three ways to pay and what each status means](Documents/HOW_IT_WORKS_EN.md#payments). If the connection dropped, check the existing payment before paying again. |
| Understand your balance | [An example with two payments](Documents/PROOFS_EN.md). Learn what ZeroRisk proves, why peers are needed and how the wallet finds your coins. |
| See what changed | [From version to version](#versions) · [Changelog](CHANGELOG.md) |

<a id="versions"></a>
## What changed from version to version

<!-- versions:start -->
| Version | In short | See |
|---|---|---|
| **0.6.9**, 2027-01-02 | Quick coin search, GlauxMail and a new main screen | [what is new](Documents/RELEASE-0.6.9.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/36ef91bd8f996be2664c69c60d31fe94ea31a48f) · [commits: 33](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.8...v0.6.9) |
| **0.6.8**, 2026-12-31 | Calm payments, Tor by itself and two rounds of review | [what is new](Documents/RELEASE-0.6.8.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/5e5a0f9f2e08b702054c0820b13f6329e13c5802) · [commits: 30](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.7...v0.6.8) |
| **0.6.7**, 2026-12-30 | Security, finding Tor and honeycomb buttons | [what is new](Documents/RELEASE-0.6.7.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/5a77ce5499ecb2f32d9045186b91e275452b8c50) · [commits: 91](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.6...v0.6.7) |
| **0.6.6**, 2026-12-28 | A calmer main screen and a calculator | [what is new](Documents/RELEASE-0.6.6.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/f06c735bff048c3363a59cf7582903d927b4cf0d) · [commits: 32](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5T...v0.6.6) |
| **0.6.5T**, 2026-12-27 | Simple view and a steady connection on Android | [what is new](Documents/RELEASE-0.6.5T.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/228d452bb84734bccdade662da0158ce2244d2b0) · [commits: 82](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5...v0.6.5T) |
| **0.6.5**, 2026-12-26 | Security and Linux | [what is new](Documents/RELEASE-0.6.5.md#en) · [all code changes](https://github.com/DanilaGrinRus/GrinSight/commit/c4f1e159aba1d1513bf487fd43a489b3a2b9c52c) · [commits: 44](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.4...v0.6.5) |
<!-- versions:end -->

“All code changes” is one page with everything between two versions. [All versions](https://github.com/DanilaGrinRus/GrinSight/commits/versions) are one commit each; [separate commits](Documents/COMMITS.md) are listed too.

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-windows-x64-portable.exe) |
| macOS: Apple silicon 26+, Intel 15+ | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-macos-universal.dmg) |
| Linux x86_64, Skia, glibc 2.39+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-x86_64.tar.gz) |
| Linux x86_64, compatibility, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-compat-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-compat-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-linux-compat-x86_64.tar.gz) |
| Android 8+, ARM64 | [ARM64](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/GrinSight-0.6.9-android-arm64.apk) |

A Mac with Apple silicon needs macOS 26, one with Intel macOS 15 or later. For Apple silicon with macOS 14–15 and Intel with macOS 11–14, [version 0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) remains.

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.9/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.6.9.zip)

**Updating?** Keep your recovery words and the backups you need. Install the new version over the old one. Windows portable looks for a `data` folder next to the program. From 0.6.7 on, the wallet can download a new version and check its signature when you press “Download the update”; you install it yourself. On Android it gives a link.

**Switching to v2 contact cards is permanent.** Back up your profile before switching. Opening 0.6.9 alone does not upgrade your cards. A profile restored from a transfer file with earlier payments can no longer be opened in 0.5.6. Once you confirm the switch, version 0.5.5 can no longer open that profile.

The Windows and macOS packages have no publisher certificate. [Check your download](Documents/VERIFY_EN.md) explains how to verify the signature on the list and compare the checksum for your file.

## What the wallet verifies

The bundled Mainnet point proves the history up to its block: headers, kernels, unspent outputs and their balance. The wallet checks the headers by itself and uses the point only when its block is on the best chain it has checked. It then checks newer blocks and finds your coins locally.

[Plain-language explanation](Documents/PROOFS_EN.md) · [Math and trust assumptions](Documents/MATHEMATICS_EN.md) · [Run the verifier](Documents/VERIFY_EN.md#point)

## Release checks

[Checks and limits of 0.6.9](Documents/RELEASE-0.6.9.md#en) · [Security fixes in 0.6.7](Documents/RELEASE-0.6.7.md#en) · [Report a vulnerability](SECURITY.md). In particular, OrkoSwap deposit addresses were tested only on a simulated server.

## Code map

The wallet runs as several programs. The window talks to the wallet process, which keeps the keys and signs. The chain, Tor, Nostr and the exchange run as separate processes and never receive the seed.

| Folder | What is inside | Start reading |
| --- | --- | --- |
| [`Source/ui`](Source/ui) | The window for Windows, Linux and Android, built with Slint: layout in `app/ui`, behaviour in `app/src`, translations in `app/lang` | [lib.rs](Source/ui/app/src/lib.rs) |
| [`Source/apple`](Source/apple) | The Mac window in SwiftUI; the wallet beneath it is the same | [GrinSightApp.swift](Source/apple/App/macOS/GrinSightApp.swift) |
| [`Source/paycore`](Source/paycore) | The payment core: keys, journal, signing and the wallet process | [README.md](Source/paycore/wallet/README.md) |
| [`Source/chain`](Source/chain) | The chain program: peers, headers, blocks and proof verification | [README.md](Source/chain/README.md) |
| [`Source/onion`](Source/onion) | Payments to a Grin address over Tor | [main.rs](Source/onion/src/main.rs) |
| [`Source/tor-bridges`](Source/tor-bridges) | Tor bridges: parsing and setup | [lib.rs](Source/tor-bridges/src/lib.rs) |
| [`Source/transport`](Source/transport) | Nostr, the board and the OrkoSwap exchange | [README.md](Source/transport/README.md) |
| [`Source/update`](Source/update) | Checking the signature of new releases | [lib.rs](Source/update/src/lib.rs) |
| [`Source/android`](Source/android) | The Java part of the Android app | [FlyActivity.java](Source/android/java/org/grinsight/fly/FlyActivity.java) |
| [`Source/installer`](Source/installer) | The Windows installer | [grinsight.iss](Source/installer/grinsight.iss) |
| [`Source/tools-release`](Source/tools-release) | Building and checking the packages | [README.md](Source/README.md) |
| [`Source/tools-audit`](Source/tools-audit) | Checks of dependencies and build scripts | [OFFLINE-RELEASE-INPUTS.md](Documents/OFFLINE-RELEASE-INPUTS.md) |
| [`Source/vendor`](Source/vendor) | Pinned copies of the Grin libraries with our changes | [NOTICE.md](NOTICE.md) |
| [`Source/docs`](Source/docs) | The rules of the core and the decisions behind them (in Russian) | [README.md](Source/docs/README.md) |
| [`site`](site) | The website | [index.html](site/en/index.html) |

The programs that produce and check the chain history proofs live in a repository of their own, [GSZKR](https://github.com/DanilaGrinRus/GSZKR).

## License

GrinSight's own code is available under [MIT](LICENSE). The guides and diagrams use [CC BY 4.0](LICENSE-DOCS.md). Credit DanilaBear as the author. [Third-party components](NOTICE.md) keep their own licences. Packages that include Slint are distributed as a whole under GPL version 3. [Source for 0.6.9](https://github.com/DanilaGrinRus/GrinSight/tree/v0.6.9).
