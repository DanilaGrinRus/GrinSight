<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.1

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (by sampling the accumulated work, after the FlyClient scheme), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-main-en.png" width="800" alt="GrinSight 0.5.1 main window in the Instrument theme, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-windows-x64-portable.exe) |
| macOS 11+, Apple silicon and Intel, no Tor bridges | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-macos-universal.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/GrinSight-0.5.1-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.1) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.1.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.1

- **Receiving by itself.** Unattended receive is on by default, so payments by Tor and Nostr arrive with the window closed on a phone; switching it off is kept.
- **GlauxMail without Tor and without typing an address.** The wallet finds how it can be reached: a port on the router (UPnP, NAT-PMP), IPv6, the local network, and NAT punching over UDP agreed through Nostr. On every system now.
- **Main window.** The chat and the exchange are tabs of one block; a tile with the GRIN price opens the board, the exchange and the swaps. Contacts with new messages are lit with their count.
- **Send form:** nine places at most, "Send all", a percentage, 10 % and 25 %. The card and QR "To a file" go through "Save as".
- **Chain:** an unreadable segment is asked elsewhere instead of stopping the archive; a sleep of the computer does not drop the peers.

## Earlier: 0.5.0

- **Contacts.** A payment a contact sent stands in the conversation with them. A contact card is a short text, `grinsight:contact?…`, passed as text, a file or a QR code, without the website. The message key (npub) can be carried to another wallet, for the password.
- **Board.** Replies not yet seen are counted on the board's tile, its tab and the listing; on Android a notice says one came.
- **Sharper text** on Windows, Linux and macOS, and "Compare the check code" opens the check itself.

## Earlier: 0.4.9, 0.4.9A, 0.4.9B and 0.4.9C

- **Instrument theme.** A chain check scale above the balance and Tor and Nostr lamps that turn green only when they really work, with a hint for every state. Four colours: cyan, honey, black and white with gold, and emerald.
- **Connection.** The chain syncs directly again while payments and messages go through Tor; "Sync the Grin chain through Tor too" is a switch for those who want it. The connection check keeps Tor's directory between checks and gives Snowflake the time a cold start needs. Tor and Nostr share one Network window.
- **Payments to contacts.** Amount and Send; the fee, chosen outputs and other ways are under "All options". Asking a contact for GRIN makes an invoice.
- **Sign-in.** The main window opens at once with the last known balance while the chain is still being checked; sending waits for the check. A quick lock and sign-in no longer hangs on "Opening…".
- **Chain.** The state the wallet follows the chain from is collected anew about once a week, so the start and the file of blocks no longer grow without end.
- **Phone.** Four sections at the bottom, windows that come up from the bottom edge, and the 24 words typed on the wallet's own keys, so the phone's keyboard never sees them. Under the latest payments, one press leads to the exchange, the board, the outputs and the connection. Screenshots are allowed except on the pages of the password and of the words.
- **Several wallets side by side**, each with its own password and its own 24 words, on the phone and on the computer.
- **Classifieds board** (off by default). Listings over Nostr, each signed by a new key, with proof of work.
- **Exchange through OrkoSwap** (off by default). 2FA sign-in, an order book, limit orders that can be cancelled, deposits and withdrawals as wallet payments. The exchange is reached over Tor; a wallet that works without Tor reaches it directly only with a permission of its own. Funds stay with the exchange during a deal; this is not an atomic swap.
- **Other coins** (off by default). TRON and Solana receiving addresses from the same 24 words.

[Release notes](Documents/RELEASE-0.5.1.md)

## How to use it

1. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
2. **Choose how to connect.** After the password the wallet offers to find a connection: Tor directly, obfs4 bridges or Snowflake. Your own bridges and a direct connection without Tor are in the Network window.
3. **Wait for VERIFIED.** The first check takes longer; reopening is quick.
4. **Receive** at your `grin1` address over Tor, from contacts over Nostr, or by hand as a Slatepack.
5. **Send** to a contact, an address or by hand. The amount, fee and recipient are shown before signing.
6. **Verify a contact** with the six check words in the chat.

## Tested, and not

Tested: automated tests of the core, the chain process, delivery, the board and the exchange; 201 window tests and 260 layout checks; at build time the Windows and Linux (Debian 10) packages pass the wallet scenario; the APK signature is matched against earlier releases.

Not tested: no independent human cryptographic audit yet; the APK has not run on a real phone.

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.4.7A security review](Documents/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
