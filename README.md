<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.1G

A light Grin wallet that verifies the chain itself, on your device. It checks the headers and their proof of work, the history before its starting point (by sampling the accumulated work, after the FlyClient scheme), the state your coins depend on, and every new block. Public nodes of different operators confirm the tip. No full node of your own, and no change to Grin's consensus.

<p align="center">
  <img src="site/shot-main-en.png" width="800" alt="GrinSight 0.5.1G main window in the Instrument theme, with sample data">
</p>

## Download

| System | Package |
|---|---|
| Windows 10/11 x64 | [Installer](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-windows-x64-setup.exe) · [Portable](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/GrinSight-0.5.1G-android-arm64.apk) |

[All release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.1G) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.1G/SHA256SUMS.txt.sig) · [Source at the tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.1G.zip)

The packages carry no Microsoft or Apple certificate, so Windows warns about an unknown publisher. The SHA-256 list is signed with the author's Ed25519 key. In-app updates are off: install the new version over the old one, the wallet and its history stay. The APK has the same signature as earlier releases.

## New in 0.5.1G

- **A starting point with a proof.** A new Mainnet wallet starts at height 4,134,220. That point comes with a zero-knowledge proof (RISC Zero) of the whole header history from the first block, which the wallet checks itself on the device. The anchor then moves forward with verified headers and survives restarts and damaged copies.
- **Tor.** WebTunnel bridges; bridge mode never falls back to plain Tor without asking; Snowflake gets up to 300 s for a cold start; the chain's Tor client restarts after repeated network errors.
- **Payments.** Any row of All payments opens a card. "Technical details" there shows the kernel ID, the slate ID, the output commitment and the fee. Invoices, consolidation and take-back are checked against the confirmed amounts in the same request as the signature.
- **Main page.** Send and Receive at the top. Under them the delivery row: Tor or By hand, GlauxMail and "Board and exchange". GRIN's price stands apart, and the Grin sign replaces the word GRIN.
- **Board and exchange** in a window of its own that moves independently of the main one. On OrkoSwap: "Have a look" without an account, a compact sign-in form, and "Make an account" with the exchange's .onion address for Tor Browser.
- **24 words on a computer** go into numbered cells. A pasted list falls into place by itself.
- **Problems → Logs.** Each error of the session is one line with its count, without repeats.
- **macOS** packages are for Apple silicon only from this release, and they now have Tor bridges.

## Earlier: 0.5.1

- **Receiving by itself.** Unattended receive is on by default; switching it off is kept.
- **GlauxMail without Tor and without typing an address.** A port on the router (UPnP, NAT-PMP), IPv6, the local network, and NAT punching over UDP agreed through Nostr. On every system.
- **Send form:** "Send all", a percentage, 10 % and 25 %. **Chain:** an unreadable segment is asked elsewhere; a sleep of the computer does not drop the peers.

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

[Release notes](Documents/RELEASE-0.5.1G.md)

## How to use it

1. **Create or restore** a wallet. Set a password for this device and write down the 24 words. Windows portable keeps the wallet in the `data` folder next to the file.
2. **Choose how to connect.** After the password the wallet offers to find a connection: Tor directly, obfs4 bridges or Snowflake. Your own bridges and a direct connection without Tor are in the Network window.
3. **Wait for VERIFIED.** The first check takes longer; reopening is quick.
4. **Receive** at your `grin1` address over Tor, from contacts over Nostr, or by hand as a Slatepack.
5. **Send** to a contact, an address or by hand. The amount, fee and recipient are shown before signing.
6. **Verify a contact** with the six check words in the chat.

## Tested, and not

Tested: automated tests of the core, the chain process, delivery, the board and the exchange; 357 window tests with the layout audit; at build time the Windows and Linux (Debian 10) packages pass the wallet scenario; an upgrade over 0.5.1 keeps the profile on Windows, Linux, Android and macOS; a live Mainnet start from the proven point without funds, and a Testnet payment; the APK signature is matched against earlier releases.

Not tested: no independent human cryptographic audit yet; Tor bridges on a real ARM64 phone; GlauxMail between two real networks.

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.4.7A security review](Documents/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
