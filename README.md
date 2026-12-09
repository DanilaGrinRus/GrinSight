<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.2C

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (a zero-knowledge proof of the whole header history from the first block), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-main-en.png" width="800" alt="GrinSight 0.5.2C main window in the Instrument theme, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/GrinSight-0.5.2C-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.2C) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.2C/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.2C.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.2C

0.5.2C is the first public release after 0.5.2A. It brings what was prepared as 0.5.2B, and on top of it:

- **The standard keys of grin-wallet.** New outputs take the path `m/0/0/n`, as in grin-wallet, so the same words show the same coins in both wallets. The counter of that path is set when a wallet is created, after the search for earlier coins on a restore, and past any index the chain shows was used elsewhere. Outputs on other paths are spent first, and a button in the list of outputs moves them to the standard paths at once.
- **Money spent elsewhere.** When the same words spend coins in another program, the feed shows one line per block: "Spent outside GrinSight".
- **A new first window.** It opens once, after a wallet is created or restored: connection, messages, the board and the exchange, with their state on the left; later it is in Help.
- **Feed.** Amounts lined up on the point, "in block N" for payments deep in the chain, the chain status, the network and Tor together in the header, a quiet line where no conversation is chosen, the wallets 1/2/+ labelled.
- **Small things.** "Copy the words" when a wallet is made, key numbers on outputs, a shorter chain status line, larger Accept and Decline, a wider conversation, Tor on and off in the Feed header, the board and your contact visible while Nostr connects.

## Also new since 0.5.2A (prepared as 0.5.2B)

- **Two approaches in one program.** Instrument panel, the stable one, is on by default: everything you need, one click away. Feed, marked "in active testing", is a compact, smart design: events in one stream by day, the chain check's progress under the balance, a line that finds and does, the board in two or three columns and the exchange in a window of its own. Settings → Appearance → Interface; a phone stays on the Instrument panel.
- **Ask for GRIN in the conversation.** The request reaches the contact as a card: they pay it or decline, and you can cancel it until it is paid. Incoming is now Notifications, and the card with a payment's steps is back. An unsigned incoming payment can be given up and an invoice's text shown again.
- **Keys never repeat.** After a restore from the words, and on a second device, the wallet makes no output that repeats a known commitment. Invoices issued before the search for earlier coins ends are checked again; one whose key is taken is cancelled, and you are told. More than 100 key branches bring a warning in Problems.
- **Contacts on Nostr.** A published contact carries #grinsight and up to five tags of its own and renews itself over Tor. If you wish, the contact book is kept on relays, sealed, and brought back after a restore.
- **Board and network.** A slow relay no longer hides other listings, and yours reaches every relay. Over Tor the wallet's node introduces itself to peers as GrinSight. Typing the recovery words keeps the cursor in its cell.

[Release notes](Documents/RELEASE-0.5.2C.md) · [Earlier releases](Documents/RELEASE_NOTES_EN.md)

## How to use it

1. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
2. **Choose how to connect.** After the password the wallet offers to find a connection: Tor directly, obfs4 bridges or Snowflake. Your own bridges and a direct connection without Tor are in the Network window.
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
