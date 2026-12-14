<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.4

[Download 0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Release notes](Documents/RELEASE-0.5.4.md)

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (a zero-knowledge proof of the whole header history from the first block), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-flow-en.png" width="800" alt="GrinSight main window in feed mode, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.4.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.4

- **Connection centre.** Check how each service connects, test Tor bridges and Nostr relays, and replace slow Grin peers. New wallets start with classifieds enabled. Existing wallets keep their settings.
- **Payments.** Open a payment to see which steps are complete. If the result is unclear, check the transaction before trying again.
- **Privacy.** Use the eye button or Ctrl+Shift+H on desktop to hide personal details while keeping the network status visible. Lock the wallet before leaving your device.
- **Appearance.** The feed, instrument dashboard and receive screen have a new look. Choose from five colour schemes, including Aurora.

[Release notes](Documents/RELEASE-0.5.4.md) · [What came in 0.5.3B](Documents/RELEASE-0.5.3B.md) · [Earlier releases](Documents/RELEASE_NOTES_EN.md)

## How to use it

1. **Choose how to connect.** Select a language and network settings on first launch. You can later change Tor bridges and routes for each service in the connection centre.
2. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
3. **Wait for VERIFIED.** The first check takes longer; reopening is quick.
4. **Receive** at your `grin1` address over Tor, from contacts over Nostr, or by hand as a Slatepack.
5. **Send** to a contact, an address or by hand. The amount, fee and recipient are shown before signing.
6. **Verify a contact** with the six check words in the chat.

## Tested, and not

1,196 tests passed, including 484 interface tests. 46 tests were skipped. The packaged wallet passed 133 checks on Windows portable, Linux and macOS on Apple silicon.

The signed ARM64 APK passed installation and three launches in the emulator, including recovery of a stopped wallet process. Both APKs retain the 0.5.3B signing certificate. All nine files match the signed SHA-256 manifest. Windows portable 0.5.3B verified the new portable package. This release was not tested on a physical Android phone. Windows and macOS packages have no Microsoft or Apple publisher certificate.

Tor bridges on a physical ARM64 phone and GlauxMail across separate networks still need testing.

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.5.2 security check](Documents/RELEASE-0.5.2-SECURITY.md) · [0.4.7A security review](Documents/archive/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
