<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.3A

> The released version is 0.5.3A; the downloads below are that release. The source of this branch is ahead of it: it is 0.5.3B in preparation (its test builds are named 0.5.3T, not signed, not a release). What it has so far: [Documents/RELEASE-0.5.3B.md](Documents/RELEASE-0.5.3B.md).

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (a zero-knowledge proof of the whole header history from the first block), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-main-en.png" width="800" alt="GrinSight 0.5.3A main window in the Instrument theme, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3A) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.3A.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.3A

- **Group conversations.** "Groups" beside the contacts: tick two or more contacts, name the group, write. Each member gets every message encrypted as usual, with the sender's name above it. Only text, no payments in a group.
- **A new wallet without leaving the open one.** "+" opens a small window: name, password, 12, 18 or 24 words, three typed back, then "Go to it now" without the page of the password.
- **WebTunnel by itself.** With no bridge line of your own, WebTunnel bridges for your country are asked of the Tor Project through a CDN, as Tor Browser does; when Tor works another way, fresh ones are taken through it.
- **What to check.** "Check all", or ticks for Tor directly, obfs4, Snowflake and WebTunnel.
- **Wallets from the archive** of a clean installation, with their date: bring back the ticked or all. The list of wallets is always open.
- **Small things.** The name on the contact card is asked once; the address book looks like the people of Feed; the message key can travel in a sealed address book; Alt signs on Windows reach the field; Gate's MEMO in the send window.
- **Security.** The onion service, Tor connections and the store were tightened after a line-by-line review.

[Release notes](Documents/RELEASE-0.5.3A.md) · [What came in 0.5.3](Documents/RELEASE-0.5.3.md) · [Earlier releases](Documents/RELEASE_NOTES_EN.md)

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
