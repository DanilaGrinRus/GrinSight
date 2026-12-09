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

## Earlier: 0.5.2A

- **One main screen, Instrument.** The main screen is the Instrument design, in four tints; black and white is the default. The right block keeps the conversation alone: the exchange and the board open in windows of their own, from the buttons next to GlauxMail.
- **Incoming.** A block under the payments that is always there: three short rows (what waits for you first, then the payments of your contacts on their way), the whole list in a window, and one line when your listings have replies. The payments' column is a little wider, and the columns grow with the window up to a limit.
- **12, 18 or 24 words.** A wallet is made and restored with 12, 18 or 24 words.
- **Your contact on the board.** After a message key is made, the wallet asks whether to publish your contact; "Publish my contact" in My details asks the board first whether it is already there.
- **Keys and small things.** First steps after a new wallet; Ctrl+S sends, Ctrl+R receives, Esc closes; a double click on a contact opens the conversation; "Find coins" next to "Manage coins"; empty lists say what to do; small text is 12 px. "Always send by hand" moved from the main screen to Settings, Payments. Outgoing arrows are readable on the Emerald tint.

## Earlier: 0.5.2

- **The exchange from the main screen.** "Add funds" and "Withdraw funds" open a small window over the main one instead of the terminal: the amount or a share of it (10 %, 25 %, a percentage, "Deposit all" with the network fee taken out of the sum), the steps of the transfer and its confirmation. The buttons no longer come and go: when a step cannot go now, the line under them says why. A request made while the exchange is busy goes at the first chance, and you still confirm it.
- **OrkoSwap terminal.** My orders under the order book; "Deposits and withdrawals" as a list of their own. "Direct connection" next to the Tor lamp reaches only the exchange without Tor, after a confirmation; "Back to Tor" returns at once. "Make an account" opens a window with the exchange's .onion address and a Copy button.
- **Board.** An address book of people who chose to be found: a name and a few words, no message key and no wallet address published; contacts are exchanged in the private reply. The board is a tab beside the exchange and opens in a window of its own with its feed. 117 places in seven languages.
- **GlauxMail.** A direct channel from a conversation: the invitation goes as a message after you see which address the contact will learn. GlauxMail in three steps, every refusal says why, and it can run beside Tor if you agree.
- **Contacts.** The contact book can be saved with its conversations, with a file password or without one, and brought back; a conversation can be cleared on this device. After the automatic contact check you confirm the identity yourself.
- **Chain.** Twelve peers while the blocks catch up with the tip (about twice as fast in our measurement; a phone keeps eight). The search for old money skips empty stretches and passes over the state fewer times. The sampled history proof (GSHP1) left the build: the start is gated by the ZeroRisk receipt and the chain program is about 16 MB smaller. Every stage of synchronisation is measured in the chain journal.
- **Interface.** "Manage coins" and "Find coins"; Sync details under Auto-receive; messages show their local date and time; buttons never wrap or cut their labels.

A profile with archived or cleared conversations does not open in 0.5.1G and earlier.

## Earlier: 0.5.1G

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

[Release notes](Documents/RELEASE-0.5.2C.md)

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

[How it works](Documents/HOW_IT_WORKS_EN.md) · [The mathematics](Documents/MATHEMATICS_EN.md) · [RFC: history proof, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [0.4.7A acceptance and timings](Documents/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.5.2 security check](Documents/RELEASE-0.5.2-SECURITY.md) · [0.4.7A security review](Documents/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.
