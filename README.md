<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

<p align="center"><img src="site/app-mark.png" width="96" height="96" alt="GrinSight"></p>

# GrinSight 0.5.4A

A **Grin** wallet for Windows, macOS, Linux and Android. Receive GRIN at your address, pay a contact or exchange payment messages manually. You can use the wallet without installing a separate full node.

[Download 0.5.4A](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4A) · [First steps](Documents/HOW_IT_WORKS_EN.md) · [Check your download](Documents/VERIFY_EN.md) · [All documents](Documents/README.md)

<p align="center">
  <img src="site/shot-flow-en.png" width="800" alt="GrinSight main window in feed mode, with sample data">
</p>

## What would you like to do?

| Task | Where to start |
| --- | --- |
| Restore a wallet | [Restoring and finding old coins](Documents/HOW_IT_WORKS_EN.md#recovery). Check the profile and network, then wait for the scan to finish. |
| Receive GRIN or check a payment | [Three ways to pay and what each status means](Documents/HOW_IT_WORKS_EN.md#payments). If the connection dropped, check the existing payment before paying again. |
| Understand your balance | [An example with two payments](Documents/PROOFS_EN.md). Learn what ZeroRisk proves, why peers are needed and how the wallet finds your coins. |
| Compare versions | [Changes since 0.5.4](Documents/RELEASE-0.5.4A.md#en) · [Changelog and commits](CHANGELOG.md) |

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-linux-x86_64.tar.gz) |
| Android 8+, arm64 / x86_64 | [ARM64](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-android-arm64.apk) · [x86_64](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/GrinSight-0.5.4A-android-x86_64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4A) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4A/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.4A.zip)

**Updating?** Keep your recovery words and the backups you need. Install the new version over the old one. Windows portable looks for a `data` folder next to the program. In-app updates are disabled in this release.

Previously hidden entries are visible again in 0.5.4A. Hide them again if needed. Manually importing a `.gsz` and `.gsk51` pair irreversibly changes the verification mode for that profile. A normal upgrade does not need this import.

The Windows and macOS packages have no publisher certificate. [Check your download](Documents/VERIFY_EN.md) explains how to verify the signature on the list and compare the checksum for your file.

## What the wallet verifies

The bundled Mainnet checkpoint covers block **4,149,868**. The wallet verifies header and kernel history. The range proof applies to the state at that block when the branch and verification mode match. The wallet then checks newer blocks and finds your coins locally.

[Plain-language explanation](Documents/PROOFS_EN.md) · [Math and trust assumptions](Documents/MATHEMATICS_EN.md) · [Run the verifier](Documents/VERIFY_EN.md#point)

## Release checks

[Checks and release limitations](Documents/RELEASE-0.5.4A.md#en). In particular, OrkoSwap deposit addresses were tested only on a simulated server.

## License

GrinSight's own code is available under [MIT](LICENSE). The guides and diagrams use [CC BY 4.0](LICENSE-DOCS.md). Credit DanilaBear as the author. [Third-party components](NOTICE.md) keep their own licences. Packages that include Slint are distributed as a whole under GPL version 3. [Source for 0.5.4A](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.4A).
