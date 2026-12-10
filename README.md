<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.3

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (a zero-knowledge proof of the whole header history from the first block), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-main-en.png" width="800" alt="GrinSight 0.5.3 main window in the Instrument theme, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/GrinSight-0.5.3-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.3.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.3

- **A first start before any wallet.** The language, "Do you already know Grin?", three short cards for a newcomer (no addresses, what makes Grin private and what Tor gives, three ways to pay) and one window of choices: Tor, directly or by service, bridges, a Nostr key in one click and publishing the contact, loading blocks while Tor is checked. The answers are kept until the first unlock, even across a restart; after it, a window shows the three ways to pay on the wallet itself.
- **Wallets with names.** "Savings (2)": the name in the window, the number on the folder. The name in the header opens a menu — rename, open another, add one — in Instrument, in Feed and on a phone. Deleting takes the password once you tick that the words are written down.
- **The first check step by step.** Until VERIFIED the details list the steps with the time of each; the step in progress has its own clock and what it has got so far; the time of this opening beside the mark runs to VERIFIED and stays as the time it took.
- **Board.** Switched off, it is one card; while Tor starts, it says it waits for Tor; a button asks the relays again.
- **Windows installer.** A clean installation: everything old to an archive beside it, or deleted for good, with a warning about the 24 words.
- **Small things.** Payment lines in Feed no longer blink with a new block; switching wallets from Feed no longer drops to the password page; the browser version left the code, large files were split into modules, and a debug log by part can be switched on (`GRINSIGHT_LOG`).

[Release notes](Documents/RELEASE-0.5.3.md) · [What came in 0.5.2C](Documents/RELEASE-0.5.2C.md) · [Earlier releases](Documents/RELEASE_NOTES_EN.md)

## How to use it

1. **Choose how to connect.** On the first start the program asks the language, tells about Grin in short if you wish, and lets you choose: everything through Tor, directly or by service, bridges where Tor is blocked, a Nostr key. Your own bridges and a direct connection without Tor are later in the Network window.
2. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
3. **Wait for VERIFIED.** The first check takes longer; reopening is quick.
4. **Receive** at your `grin1` address over Tor, from contacts over Nostr, or by hand as a Slatepack.
5. **Send** to a contact, an address or by hand. The amount, fee and recipient are shown before signing.
6. **Verify a contact** with the six check words in the chat.

## Tested, and not

Tested: automated tests of the core, the chain process, delivery, the board and the exchange; 277 window tests and 375 layout tests; at build time the Windows and Linux (Debian 10) packages pass the wallet scenario, the macOS package is built and checked on Apple silicon; the APK signature is matched against earlier releases.

Not tested: no independent human cryptographic audit yet; Tor bridges on a real ARM64 phone; GlauxMail between two real networks.

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.5.2 security check](Documents/RELEASE-0.5.2-SECURITY.md) · [0.4.7A security review](Documents/archive/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
