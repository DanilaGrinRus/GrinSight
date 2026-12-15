# GrinSight 0.5.4 in five minutes

[Get the release](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Verification and formulas](MATHEMATICS_EN.md) · [Changelog](../CHANGELOG.md) · [Русский](HOW_IT_WORKS_RU.md)

## First launch

1. **Create a wallet** or **restore one** from your recovery words. Write the words down in order away from the device. Your password opens the local copy. The words can restore access to your coins. Keep them private.
2. Open the **Connection Centre**. Its diagram shows which services use Tor and which connect directly. With a direct connection, the remote node sees your IP address. Direct access for the board and the exchange requires separate consent.
3. Wait for **Verified**. After a restore, also wait for the search for older outputs to finish. The displayed amount can change during these checks.

## Why does it download anything?

Grin stores coins in separate pieces called **outputs**. Two spendable outputs of 1 and 2 GRIN give you 3 GRIN before fees. The wallet works out your balance on your device.

| Step | What the wallet does |
| --- | --- |
| History | Verifies the bundled ZeroRisk receipt locally. It shows that a RISC Zero program checked Mainnet header history through block **4,134,220**. |
| Headers | Fetches the next headers and checks their links, difficulty rules and proof of work. It prefers the valid branch with more accumulated work. |
| State and blocks | Fetches parts of a Grin archive from peers, checks them against commitments in the header and applies subsequent blocks. |
| Tip | Checks the chain tip and the time with public nodes run by different operators over HTTPS. Insufficient agreement can delay readiness. |
| Your coins | Uses local keys to read data from output range proofs and recognise outputs that belong to you. |

**The search can find outputs older than the starting point.** What matters is whether an output is still unspent. The receipt contains no personal list of coins, so restoring from words still requires network data. See [what each check establishes](MATHEMATICS_EN.md).

## Receive and send

- **Grin address.** Open Receive and share your address or QR code. For automatic receipt at an address, leave the wallet open and check that Tor is working.
- **Contact.** Exchange contact cards. Before paying someone for the first time, compare the six contact verification words over another channel. Never share wallet recovery words during this check.
- **Manual payment.** Pass on the Slatepack text, get the reply and finish the payment in the wallet. Keep payment messages private.
- **Before sending**, check the recipient, amount, fee and total debit. With Send all, the fee reduces the amount received.

The interface shows progress. The wallet process holds the keys and signs payments. Tor and Nostr services carry messages. The chain process broadcasts the finished transaction and checks blocks. Open a row in All payments for the current status, fee and identifiers.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| Zero after restoring | Check the selected wallet, Mainnet or Testnet, block height and search progress. If needed, run Find coins and review available, reserved and immature outputs. |
| Still waiting for the tip | Check peers, Tor, device time and the log in the Connection Centre. Connecting to a peer alone cannot confirm the tip. |
| Signed but not in a block | Check the payment details and wait for sync. Starting another payment for the same amount risks paying twice. |
| Coins returned but old labels are missing | Recovery words help locate unspent outputs. Messages, labels and full payment records may exist only in the old profile. |

## What else to back up

Back up your Nostr messaging key and export the address book with any conversations you want to keep. Use a password for backups. Before reinstalling, check that you have the recovery words and backups you need. Removing the app from a phone can delete local data.

New wallets enable the classifieds board. Publishing requires your action. A listing name does not establish identity. GlauxMail supports direct delivery. The exchange holds funds while you trade.

## Where data lives

| System | Place |
|---|---|
| Windows, installed | `%LOCALAPPDATA%\GrinSight\data` |
| Windows, portable | `data\` next to the program |
| Linux | `~/.local/share/grinsight` |
| macOS | `~/Library/Application Support/GrinSight` |
| Android | the app's own storage |

[Release checks](RELEASE-0.5.4.md) · [All documents](README.md)
