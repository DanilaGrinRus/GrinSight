# GrinSight — "Revelio for your coins" 🐻

This text describes version 0.5.2.

## What is it?

GrinSight is a light wallet for Grin. It does not run a full node and does not ask a server for your balance. It takes headers, state and blocks from Grin nodes, verifies them on your device and shows a balance only on a tip it has verified itself and public nodes of different operators have confirmed. Grin's consensus is not changed.

## How does it work?

Separate programs start when you open the wallet, each with its own job:

- **the window** — what you see; it holds no keys;
- **the wallet process** — keeps the keys, signs, keeps a journal encrypted with your password; GlauxMail goes through it too;
- **the chain process** — checks where the chain starts, every header up to the tip, the state your coins depend on and every new block; asks public nodes for the tip and the time, and sends transactions;
- **the mailbox** — delivers payments and messages between contacts over Nostr through Tor;
- **the address process** — announces your `grin1…` address on Tor while the wallet is open and carries payments to and from it. It decides nothing: the wallet process does;
- **the board** and **the exchange** — start only if you turned those modules on (they are off by default).

### Where the chain check starts

A new Mainnet wallet starts at height 4,134,220. A ZeroRisk receipt ships with the program: a zero-knowledge proof (RISC Zero) of the whole header history from the first block to that height. The wallet checks the receipt itself, on the device, and does not accept the point without it. After that every header up to the tip is checked for its proof of work and the difficulty rule, and the starting point (the "anchor") moves forward with verified headers and survives restarts.

The receipt does not say that the chain is the best or the freshest one now: that comes from the headers between the point and the tip and from the public nodes' answers.

The earlier method, a sampled proof of history by accumulated work (GSHP1), left the program in 0.5.2. The mathematics of the check and its trust boundaries: [MATHEMATICS_EN.md](MATHEMATICS_EN.md).

### State and blocks

The wallet collects the state of the coins in pieces (PIBD) at the nodes' archive point and checks it against the header; it checks every block after it itself. The search for old money goes over the same verified pieces and skips the stretches where your outputs cannot be. While the blocks catch up with the tip a computer keeps up to twelve peers, a phone eight.

The main screen shows where this path is now: the check scale above the balance, Sync details in My details, and Problems with the session's error log.

## Your keys

The 24 words are created on your device and shown once. They restore the wallet anywhere; without them and without the password the money is lost. The wallet file is encrypted with your password. One device can hold several wallets, each with its own password and its own 24 words.

The message key (Nostr) and the contact book do not come back from the 24 words: save them in Recovery — the key under a password, the contact book as a file (with or without the conversations, with or without a file password).

If the wallet file is replaced by an older copy of itself, the wallet notices and does not sign payments prepared before that copy was taken.

## How to use it

1. **Check the download** against `SHA256SUMS.txt` of the release. The list is signed with the author's Ed25519 key (`SHA256SUMS.txt.sig`); the APK has the same signature as earlier releases.
2. **Create or restore a wallet**, set a password, write down the 24 words. On a computer the words go into numbered cells and a pasted list falls into place by itself; on a phone they are typed on the wallet's own keys.
3. **Choose how to connect.** The wallet offers to find a connection: Tor directly, obfs4 bridges, Snowflake or WebTunnel. Your own bridges and working without Tor are in the Network window.
4. **Wait for VERIFIED** above the balance. The first check takes longer; reopening is quick. Until then the mark says the wallet is catching up or searching.
5. **Receive.** Your `grin1…` address from Receive (or its QR code): a payment over Tor arrives by itself. Unattended receive is on by default. A Slatepack text is pasted in the same place.
6. **Send.** An amount or a share of it ("Send all", a percentage, 10 %, 25 %) and the recipient: a contact, a `grin1…` address or By hand (a Slatepack text). Before signing the wallet shows the amount, the fee and the recipient.
7. **Contacts.** A contact is added by its card (`grinsight:contact?…`, as text, a file or a QR code). A payment to a contact is delivered by itself. After the automatic check of the details you confirm the identity yourself: compare the six check words. A conversation can be cleared on this device.
8. **GlauxMail** — direct delivery without relays: a port on the router, IPv6, the local network or NAT punching. It is turned on in three steps; a direct channel can be offered from a conversation, and the wallet shows beforehand which address the contact will learn.
9. **Coins.** Manage coins next to the balance: mark outputs "do not spend", pay with chosen ones, gather them into one. Find coins runs the search for old money again.
10. **Invoices and cancelling.** An invoice is paid from Receive. A prepared payment that is not signed is cancelled from its row in All payments; any row opens a card with the kernel ID, the slate ID and the fee.
11. **Classifieds board** (a module, off by default). Listings over Nostr, each signed by a new key, with proof of work. The address book lists people who chose to be found: a name and a few words, no keys and no addresses. We do not check listings or people.
12. **OrkoSwap exchange** (a module, off by default). 2FA sign-in, an order book, limit orders. Add funds and Withdraw funds open a small window from the main screen; a request made while the exchange is busy goes at the first chance, and you confirm it. The exchange is reached over Tor; Direct connection without Tor is for the exchange only and only after you confirm it. During a deal the funds are held by the exchange: this is not an atomic swap.

## Where the wallet lives

| System | Place |
|---|---|
| Windows, installed | `%LOCALAPPDATA%\GrinSight\data` |
| Windows, portable | `data\` next to the program |
| Linux | `~/.local/share/grinsight` |
| macOS | `~/Library/Application Support/GrinSight` |
| Android | the app's own storage |

The wallet finds the folders of earlier versions (`GrinSightLight`, `grinsight-light`) by itself. Removing or updating the program does not touch the wallet: install the new version over the old one.

## Status

Every release passes automated tests of the core, the chain process, delivery, the board and the exchange, window tests with a layout audit, and the wallet scenario in the built packages; what exactly was checked for 0.5.2 is in the [release notes](RELEASE-0.5.2.md), the dependencies in the [0.5.2 security check](RELEASE-0.5.2-SECURITY.md). There has been no independent human cryptographic audit. The packages carry no Microsoft or Apple certificate.
