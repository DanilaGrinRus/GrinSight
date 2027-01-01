# GrinSight releases

[0.6.9](RELEASE-0.6.9.md#en) · [Compare source](../CHANGELOG.md) · [0.6.9 guide](HOW_IT_WORKS_EN.md) · [Русский](RELEASE_NOTES_RU.md)

## GrinSight 0.6.9

Old coins are found in seconds: what is needed to find them comes with the program. Letters and payments to contacts go first over GlauxMail on I2P, with Nostr in reserve. A person can be added by name, with one conversation each beside your money. The main actions are honeycomb cells, and questions wait in the feed and in People. The search for Tor goes on while a payment is open. [In detail](RELEASE-0.6.9.md#en).

## GrinSight 0.6.8

A new block no longer changes the status of payments. Tor finds bridges and a working way by itself; choosing by hand moved to the back. Paying as text takes three presses, and “Paste” is on the main screen. When restoring you can name the month the wallet was made and download less. GRIN can be withdrawn from OrkoSwap over Tor. A wrong clock no longer stops the wallet. All of the code was read line by line in two rounds.

## GrinSight 0.6.7

Security errors are closed: a stranger’s card could be saved under the name of your contact, and a wallet restored from its words could repeat an earlier key. The wallet finds its way through Tor faster and looks for another one by itself when Tor stops answering. Copied words stay on the clipboard for a minute. The buttons are honeycomb cells. Please update. [More](RELEASE-0.6.7.md#en)

## GrinSight 0.6.6

The main window is narrower and calmer: the balance stays when a block arrives, the right part folds, and there is a calculator beside the price. A payment can start from the list of contacts or without an address. The board has a People tab, and the exchange window counts along the order book. The Mac now needs macOS 26, with packages for Apple silicon and Intel. [Details](RELEASE-0.6.6.md#en)

## GrinSight 0.6.5T

The wallet is simpler: what matters is in view, rare rows are under “More settings”, and payment states are in plain words. On Android a minimised wallet keeps its connection, and missed blocks download faster. There are the Forest and Day themes, the meek bridge, and sending a single payment over Tor. The Mac window is written anew in SwiftUI and needs Apple silicon and macOS 14 or later. [Details](RELEASE-0.6.5T.md#en)

## GrinSight 0.6.5

A stranger who knows the address could stop an open wallet with a malformed payment. On Linux, payments to an address over Tor did not work. Both faults are fixed. One button now adds a contact, the wallet chooses the way of a payment by itself, and everything that waits for your decision is on the main screen. Please update.

## GrinSight 0.6.4

The till can accept payments for open orders by itself. Miners get a section with pool payouts, settings and an income estimate. Both kinds of automatic acceptance stay off until you turn them on with your password. We fixed 27 faults found while checking every scenario, and the missing characters in Chinese, Japanese and Korean. [Details](RELEASE-0.6.4.md#en)

## GrinSight 0.6.3

In 0.6.2 the till and the deals of the board did not work: the wallet refused their requests. The draft of a listing, saved searches and the "Sold" mark were not kept. 0.6.3 fixes this. Ordinary payments were not affected. [Details](RELEASE-0.6.3.md#en)

## GrinSight 0.6.2

One "To" field, a payment to a contact waits up to 7 days, and a transfer file can be restored. There is a till mode, deals on the board, and the interface is also in Turkish and Spanish. 62 faults found in a review of the code were fixed. [What changed and what is not there yet](RELEASE-0.6.2.md#en).

## GrinSight 0.5.6

**Switching to v2 contact cards is permanent.** Back up your profile before switching. Opening 0.5.6 alone does not upgrade your cards. Once you confirm the switch, version 0.5.5 can no longer open that profile.

The wallet now has one responsive interface, signed contact cards, channel selection and revised peer scheduling. Linux users can choose between two editions. [Changes, limitations and checks](RELEASE-0.5.6.md#en).

## GrinSight 0.5.5

- **Profile export.** Open Settings → Recovery → Transfer file. Confirm the wallet password and choose a separate password for the encrypted `.gst` file. On Android, select the destination in the system file picker.
- **Sync.** The wallet rechecks saved blocks in parallel with bounded memory on restart. Peer discovery starts earlier. Grin API nodes serve as a fallback when peer coverage is insufficient.
- **History verification.** GrinSight supports GSZKR 0.4.6–0.4.8. When the archive is newer than the embedded proof, the wallet verifies the changes locally. Recovery covers older outputs, including block rewards from before the first hard fork.
- **Contacts and payments.** Choose a payment channel for a linked contact. Configure Tor, Nostr and GlauxMail independently. The wallet distinguishes relay acknowledgement from the recipient's reply.
- **Classifieds.** Restore hidden authors and manage direct connection consent per wallet.

**Important.** Version 0.5.5 supports export only. The file contains history, contacts, settings, communication keys and any saved exchange token. Keep it separate from its password. It excludes recovery words and spending keys. You still need the wallet recovery words to recover coins.

## GrinSight 0.5.4A

The bundled Mainnet checkpoint covers block **4,149,868**. The wallet verifies header and kernel history. The range proof applies to the state at that block when the branch and verification mode match. The wallet then checks newer blocks and finds your coins locally.

The board supports up to five photos and the exchange has a new sign-in and registration screen. Previously hidden entries are visible again in 0.5.4A. Hide them again if needed. Manually importing a `.gsz` and `.gsk51` pair irreversibly changes the verification mode for that profile. A normal upgrade does not need this import.

**OrkoSwap deposit addresses for other coins.** This feature is experimental. The response format was tested only against a simulated server. Independently check the coin, network and address in your exchange account before a transfer. Stop if they differ.

## GrinSight 0.5.4

[Compare versions and commits](../CHANGELOG.md) · [Release checks](archive/RELEASE-0.5.4.md) · [Guide](HOW_IT_WORKS_EN.md)

The Connection Centre shows routes, peers and relays. Payment details show progress. On desktop, Ctrl+Shift+H hides personal data. New wallets enable classifieds and the owner decides whether to publish. Both home layouts and the receive screen have been updated.

## GrinSight 0.5.3B

[Full release notes](archive/RELEASE-0.5.3B.md)

Contact cards can invite someone to chat. Each card has its own request limit. You can choose routes for individual services. The release includes the changes from the 0.5.3T test builds.

## GrinSight 0.5.3A

Group conversations of your contacts (text only); a new wallet made in a small window over the open one; WebTunnel bridges fetched by themselves through a CDN; "Check all" or ticks for the ways to reach Tor; wallets brought back from the archive of a clean installation; the name on the contact card asked once; the message key carried in a sealed address book; Alt signs on Windows; the fixes of a review of the onion service, Tor and the store.

[Release notes](archive/RELEASE-0.5.3A.md)

---

## GrinSight 0.5.3

A first start before any wallet: the language, three short cards about Grin for a newcomer and one window of choices — Tor, bridges, a Nostr key, loading blocks; after the first unlock, the three ways to pay on the wallet itself. Wallets with names and a menu on the name in the header, deleting with the password, the first check step by step with a clock to VERIFIED, a board that waits for Tor and can ask the relays again, a clean installation in the Windows installer. The browser version left the code.

[Release notes](archive/RELEASE-0.5.3.md)

---

## GrinSight 0.5.2C

The first public release after 0.5.2A, with everything prepared as 0.5.2B. New outputs take the standard grin-wallet path `m/0/0/n`, so the same words show the same coins in both wallets; older outputs can be moved there in one transaction to yourself. The feed shows money spent by the same words in another program. A new first window opens once, after a wallet is created or restored.

[Release notes](archive/RELEASE-0.5.2C.md)

---

## GrinSight 0.5.2B · intermediate version included in 0.5.2C

Two approaches in one program: the Instrument panel, stable and on by default, and the Feed, a compact, smart design in active testing. Requests for GRIN in the conversation, Notifications with a payment's steps, giving up an unsigned incoming payment. Keys never repeat after a restore or on a second device, and invoices issued during the search for earlier coins are checked again. Contacts on Nostr with #grinsight, renewal and a sealed copy of the contact book. The node names itself GrinSight over Tor.

[Release notes](archive/RELEASE-0.5.2B.md)

---

## GrinSight 0.5.2A

One main screen, the Instrument design in four tints with black and white by default: the conversation on the right, the exchange and the board in windows of their own, and an Incoming block that is always under the payments. Wallets of 12, 18 or 24 words; the wallet offers to publish your contact on the board after a message key; Ctrl+S, Ctrl+R and Esc. The chain and the keys are those of 0.5.2.

[Release notes](archive/RELEASE-0.5.2A.md)

---

## GrinSight 0.5.2

Deposits and withdrawals on OrkoSwap from a small window of the main screen, with shares and "Deposit all"; the buttons no longer vanish, and a request made while the exchange is busy goes at the first chance. A tidier terminal with a list of deposits and withdrawals and a Direct connection for the exchange alone. An address book on the board; a direct GlauxMail channel from a conversation; contact books saved with their conversations. Twelve peers while the blocks catch up; the search for old money skips empty stretches; the sampled history proof (GSHP1) left the program.

[Release notes](archive/RELEASE-0.5.2.md) · [Security check](archive/RELEASE-0.5.2-SECURITY.md)

---

## GrinSight 0.5.1G

A new Mainnet wallet starts at point 4,134,220. The whole header history to it is covered by a RISC Zero proof, which the wallet checks itself. Added: WebTunnel bridges, bridges on macOS (Apple silicon only), a card for every payment with its kernel ID, a separate "Board and exchange" window, entering the 24 words in cells, and Logs in Problems.

[Release notes](archive/RELEASE-0.5.1G.md)

---

## GrinSight 0.5.1

Unattended receive is on by default, so payments arrive with the window closed on a phone. GlauxMail is a direct way without Tor: the wallet finds its own address - a router port, IPv6, the local network - and can punch through NAT after agreeing over Nostr. The chat and the exchange are tabs of one block on the main screen, with the modules in a window of their own. The send form has "Send all" and percentages; an unreadable piece of the archive and a sleeping computer no longer stop the sync.

[Release notes](archive/RELEASE-0.5.1.md)

---

## GrinSight 0.5.0

A payment a contact sent stands in the conversation with them. A contact card is passed as text, a file or a QR code without the website, and the message key can be carried to another wallet for the password. The board counts the replies not yet seen and, on Android, says when one came. Text on the computer is sharper. The last release for Intel Macs.

[Release notes](archive/RELEASE-0.5.0.md)

---

## GrinSight 0.4.9C

The phone has a new layout with four sections at the bottom, and the 24 words are typed on the wallet's own keys, so the phone's keyboard never sees them. Several wallets live side by side, each with its own password. The exchange has an order book and limit orders, and is reached without Tor only with a permission of its own. An unfinished payment is cancelled from its own line, a new block is a calm state of the mark, and screenshots on the phone are allowed except on the pages of the password and of the words.

[Release notes](archive/RELEASE-0.4.9C.md)

---

## GrinSight 0.4.9B

The chain state is collected anew about once a week, so the file of blocks and the start no longer grow without end. The main window opens at once with the last known balance and does not wait for the chain process to apply its kept blocks; sending still waits for the check. "Cancel the payment" asks first. There is a macOS package again.

[Release notes](archive/RELEASE-0.4.9B.md)

---

## GrinSight 0.4.9A

The chain syncs directly again while payments and messages stay on Tor, the connection check is patient with Snowflake, and sign-in no longer stalls. The Instrument theme in four colours, chat and board side by side in the main window, a lighter start, a two-tap payment to a contact, and Linux packages again.

[Release notes](archive/RELEASE-0.4.9A.md) · [Packages and signed manifest](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.9A)

---

## GrinSight 0.4.9

Windows and Android. A classifieds board over Nostr, an exchange module for OrkoSwap over Tor, and TRON and Solana receiving addresses, all off until enabled.

[Packages and signed manifest](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.9)

---

## GrinSight 0.4.8A

Nostr can be enabled without locking the wallet. Chats keep the draft if sending fails, and two wallets can compare their six check words from the conversation.

[Release notes](archive/RELEASE-0.4.8A.md) · [Packages and signed manifest](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.8A)

---

## GrinSight 0.4.8

[Release notes](archive/RELEASE-0.4.8.md) · [Packages and signed manifest](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.8)

---

## GrinSight 0.4.7A

GrinSight checks Grin headers, unspent outputs and the selected chain tip on your device. It works with standard public nodes. Verification from genesis also produces a local checkpoint you can export with its proof.

Windows portable can be updated by closing the wallet and replacing its EXE next to the existing data folder. The migration test preserved the receiving address, history, reserved inputs and signed transaction. An unsigned draft from an earlier signing session keeps its reserve and cannot be signed again in that session.

On first opening, choose English, Russian, German, French, Simplified Chinese, Korean or Japanese. You can change the language later in Settings. The recovery form has a formatting example. The connection and sync panel shows a yellow indicator during verification. Once the wallet is ready, the panel shows a green indicator and “Ready to use”. The panel updates automatically in every theme. Automatic replies to contacts remain optional.

[Release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.7A) · [Verification report](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [Security review](archive/RELEASE-0.4.7A-SECURITY.md)

---

## Previous release · 0.4.6

GrinSight is a light wallet for [Grin](https://grin.mw). It needs no full node of its own: it checks the chain of headers from a built-in point to the tip, confirms the tip with public nodes, collects and checks the state its outputs depend on, and sends transactions through its own Tor.

0.4.6 is the first release after 0.4.4; 0.4.5 was not released on its own, and everything made for it is in here. The main new thing: **the history before the built-in point is no longer taken on trust — it is checked by sampling its work** (after the FlyClient scheme), with the proof shipped inside the program. The wallet folder is the one of 0.4.4; wallet files are read as they are. This is a research wallet. Nothing here is signed, and **the code added in 0.4.6 has not been reviewed by anyone else**; what has never run outside tests is listed under [Not checked](#not-checked).

## Download

| System | File | Size |
|---|---|---|
| **Windows 10/11 x64** — installer, no administrator rights needed | [GrinSight-0.4.6-windows-x64-setup.exe](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-windows-x64-setup.exe) | 38.8 MB |
| **Windows x64** — portable, one file | [GrinSight-0.4.6-windows-x64-portable.exe](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-windows-x64-portable.exe) | 54.2 MB |
| **Linux** — Debian 10+, Ubuntu 20.04+ | [GrinSight-0.4.6-linux-amd64.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-linux-amd64.deb) | 40.9 MB |
| **Linux** — Fedora, RHEL 8+, openSUSE | [GrinSight-0.4.6-linux-x86_64.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-linux-x86_64.rpm) | 57.0 MB |
| **Linux** — any with glibc 2.28+, Arch | [GrinSight-0.4.6-linux-x86_64.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-linux-x86_64.tar.gz) | 57.3 MB |
| **Android 8+** (arm64) | [GrinSight-0.4.6-android-arm64.apk](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-android-arm64.apk) | 59.2 MB |
| **macOS 11+** — Apple silicon and Intel, no Tor bridges | [GrinSight-0.4.6-macos-universal.dmg](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.6/GrinSight-0.4.6-macos-universal.dmg) | 109.0 MB |

The files are not signed: the checksum is the only way to know you have the file published here. Windows warns about an unknown publisher; the APK is signed with a debug key and is installed by hand.

```text
7962f6e9736b647365bd63b03f95ee9610f62574116680510434b3091db0963c  GrinSight-0.4.6-android-arm64.apk
2ba6e024661b965e91f81ccd33b65e0f345d902bdfdce3506dfc4ecaa72eb411  GrinSight-0.4.6-linux-amd64.deb
5e93405a5e02be7c02346ce74ee33bebe828f8e5e420478f15d8544d53fff03a  GrinSight-0.4.6-linux-x86_64.rpm
cd66a4942947b7c0a64f85c1eac4b6cd1655612a26b91798796bbe21763e6b29  GrinSight-0.4.6-linux-x86_64.tar.gz
4d1607358530325f5b20d16e31beac45d82950e440f74da9026aff60d9e90d40  GrinSight-0.4.6-macos-universal.dmg
06125a1433e54f79d548bed9453b58d276a3bffc2592d9d795188c80d45914b1  GrinSight-0.4.6-source.zip
49ccfde95da8d5199761cbd0f48949cc6a05cb9d2cf4d3bfbb72028a10d7d7f8  GrinSight-0.4.6-windows-x64-portable.exe
1f4e0c97d5960ada4dbac8e0c210bb2424c6cacdadfc18c7422f8c2dc84bd7ec  GrinSight-0.4.6-windows-x64-setup.exe
```

```powershell
Get-FileHash .\GrinSight-0.4.6-windows-x64-setup.exe -Algorithm SHA256
```

```sh
sha256sum --check --ignore-missing SHA256SUMS.txt
```

## What changed since 0.4.4

**The history before the point — checked, not trusted**

- The Mainnet program carries a proof of the history before the built-in point (about 8 MB). When the chain is opened the wallet checks it in under a second: with a seed taken from the point itself it picks 420 places across all the accumulated work, and for each checks the headers, the difficulty rule and the header's place in the tree the point commits to. "Details" has a line "History before the starting point".
- It follows the FlyClient scheme but is not the paper: the proof is non-interactive and made in advance, for the release. **The number of samples (420) is a margin, not yet derived for a stated error bound** — the code says so too. The hash of the built-in point itself is still chosen by the release.
- If the check fails, the wallet does not stop: it says "not checked" and works from the point as before.
- A starting point of your own now carries the path to the built-in one, so its history stays proved: by sampling up to the built-in point, and checked by your wallet from there. It is made with a button in "Details"; on another device of yours it is pasted under "Options → Own nodes and a point from another device".

**Conversations and contacts**

- Contacts on the left, the conversation on the right; search by name, time of the last message, the number of new ones. The chosen contact has signs: send GRIN, change details, delete. The head of a conversation has "Send GRIN", a window of its own (up to three on a computer) and a "⋯" menu.
- A payment to the contact stands in the conversation; days are marked "Today", "Yesterday".
- Deleting a contact is always asked in a window of its own.
- "All contacts": the whole list, delete one or all, add a list.
- Checking a contact: a six-word code, the same on both sides; the "checked" mark goes when their address changes.
- An invoice from the "Receive" window; a QR code saved as a picture.

**Money**

- "Outputs": the list of outputs, a "do not spend" mark, paying with exactly the chosen outputs, "Collect into one" and a switch to take small outputs along with payments.
- An unsigned payment is cancelled from its line; a signed one that is not in a block can be taken back — by a second transaction of the same inputs to yourself, with a full warning.
- Money of your own with no payment record (auto-receive, another copy of the wallet) shows as a line in the payments; "All payments" is a table with filters.
- Agreement to send one payment directly survives a restart. When Tor does not work, the signing window says so before signing and offers ways out, among them Tor bridges the wallet tries by itself.
- The sender's text of an incoming payment is kept and can be shown again.

**The window**

- The state ("VERIFIED" and so on) stands above the balance; "Details", "?" and "Settings" open as windows on top, with larger text.
- "Copy the words" in the "Your 24 words" window: after a minute and on lock the wallet empties the clipboard if it still holds those words.
- Tor is switched on and off without unlocking again.
- A login screen that fits a narrow screen; files held by another process are named in plain words; a "Restart the wallet" button.

## What was checked

| What | Result |
|---|---|
| Tests on Windows | 682 tests, none failed |
| The window against the real wallet process (throwaway wallets, no network) | 86 steps of 86 on Windows and Linux; macOS — the GitHub build |
| The history check | the whole history of Mainnet (4,123,322 headers) checked by the program on a synced node; the proof for the point checks in 0.6 s; an own point above the built-in one — on real Mainnet headers |
| Rules | 202 core rules and 75 display rules. The new ones have tests and deliberate breakages the tests must catch; all were caught |
| Outside review | six rounds by an AI reviewer (0.4.3–0.4.5): 53 findings, all fixed. What was added in 0.4.6 has not been reviewed. No human audit |
| Sources | `GrinSight-0.4.6-source.zip` — the tree the macOS image was built from on GitHub |

## Not checked

- **No signatures.** The Windows and Linux builds are not signed; the APK has a debug key.
- **Nobody outside has reviewed what is new in 0.4.6**: the history check, the path of an own point, the new conversations.
- **The argument for the number of samples** has not been written for Grin; 420 is a margin, not a calculation.
- **The live network.** No payment was made by this build: neither over Tor nor directly. Taking a payment back, collecting outputs, an invoice between two wallets and checking a contact between two live wallets were not run.
- **The window** was run by the author on Windows; Android only on an emulator, no real phone; macOS only on GitHub's build machine.
- **That the recipient can send the final text to the network themselves** is not claimed in the window: it was not checked with another wallet.

## Known limits

- "New" messages are counted in memory from the unlock; nothing is written to disk.
- An incoming payment is not shown in the conversation: the wallet does not know who sent it.
- The time of a payment in the conversation is taken from its block height, roughly.
- A fresh point and proof come only with a release; the older the release, the longer the first start (about 525,000 headers a year).
- Messages work between contacts only; there is no "read" mark.
- On Linux the rollback guard is tied to the password only. CentOS 7 (glibc 2.17) is not supported.

## License

GrinSight's own code is MIT. The published packages include the Slint library under GPLv3, so the packages as a whole are distributed under the GPL version 3; the license text is in every package, the sources are `GrinSight-0.4.6-source.zip`.
