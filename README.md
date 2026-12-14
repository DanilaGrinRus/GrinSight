<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.3B

[Download 0.5.3B](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3B) · [Release notes](Documents/RELEASE-0.5.3B.md)

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (a zero-knowledge proof of the whole header history from the first block), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-flow-en.png" width="800" alt="GrinSight main window in feed mode, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/GrinSight-0.5.3B-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3B) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3B/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.3B.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.3B

- **Adaptive feed.** Windows and Linux now open in the feed by default. If you selected Classic, the wallet keeps your choice.
- **Network routes.** Android suggests direct block sync and Tor for transaction broadcast and Nostr. When catching up, the wallet can connect to up to 12 peers.
- **Contact cards.** A contact card can include an invitation to chat. Each card allows one request by default. You can choose a different limit or allow unlimited requests.
- **Payments and chat.** The fee preview starts as you type the amount. Messages you have read no longer add to the unread count.

[Release notes](Documents/RELEASE-0.5.3B.md) · [What came in 0.5.3A](Documents/RELEASE-0.5.3A.md) · [Earlier releases](Documents/RELEASE_NOTES_EN.md)

## How to use it

1. **Choose how to connect.** On the first start the program asks the language, tells about Grin in short if you wish, and lets you choose: everything through Tor, directly or by service, bridges where Tor is blocked, a Nostr key. Your own bridges and a direct connection without Tor are later in the Network window.
2. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
3. **Wait for VERIFIED.** The first check takes longer; reopening is quick.
4. **Receive** at your `grin1` address over Tor, from contacts over Nostr, or by hand as a Slatepack.
5. **Send** to a contact, an address or by hand. The amount, fee and recipient are shown before signing.
6. **Verify a contact** with the six check words in the chat.

## Tested, and not

The release checks recorded 1,352 passes and 38 skips across overlapping suites. These included 459 interface and layout tests. The packaged wallet passed 133 checks on each of Windows portable, Linux and macOS on Apple silicon.

The signed ARM64 APK started in the emulator. A separate Android 17 x86_64 test updated a test build from 2993 to 2994 and retained both Testnet profiles on the login screen. We did not check balances in that upgrade test or use a physical ARM64 phone. Both APK signing certificates match 0.5.3A. There has been no independent cryptographic audit.

Tor bridges on a physical ARM64 phone and GlauxMail across separate networks still need testing.

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.5.2 security check](Documents/RELEASE-0.5.2-SECURITY.md) · [0.4.7A security review](Documents/archive/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
