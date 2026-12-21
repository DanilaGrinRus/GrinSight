# First steps with GrinSight 0.5.6

[Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.6) · [Check your download](VERIFY_EN.md) · [How your balance is calculated](PROOFS_EN.md) · [Русский](HOW_IT_WORKS_RU.md)

## Export a profile

**Profile export.** Open Settings → Recovery → Transfer file. Confirm the wallet password and choose a separate password for the encrypted `.gst` file. On Android, select the destination in the system file picker.

**Important.** Version 0.5.6 supports export only. The file contains history, contacts, settings, communication keys and any saved exchange token. Keep it separate from its password. It excludes recovery words and spending keys. You still need the wallet recovery words to recover coins.

## Where to start

**Already using the wallet on this device?** Keep the app data and install the update over the existing version. For Windows portable, keep the `data` folder next to the program. Starting the program in an empty folder may look like a first launch.

| Your situation | What to do |
| --- | --- |
| This is your first Grin wallet | Create a wallet. Choose a password and record all 24 words in order offline, away from the device. |
| You have the words for an existing wallet | Restore from your words. Check the network. Use Mainnet for real coins. Testnet is a separate network for testing. |
| You only remember the password | The password opens a local profile. Keep your app data and check which profile is selected before reinstalling anything. |

**Keep recovery words private.** Contact verification uses six different words. To receive a payment, share your address or use a delivery method below.

## Connect to the network

Open the diagram in the **Connection Centre**. Look at sync, address payments and Nostr separately. Each can use a different route.

- **Direct.** The peer or relay sees your IP address.
- **Tor.** The selected service uses Tor. If it cannot connect, open Tor bridges and check your connection method.
- **Nostr.** Relays carry messages between contacts. Relay availability and chain readiness are checked separately.

Wait for **Verified**. On the first run the wallet downloads and checks network data. Your words and the bundled proof do not contain your current balance.

### Contact cards and channels

New wallets default to direct sync and direct Nostr. Peers and relays can see your IP. Tor starts in parallel for address payments and transaction broadcasts. If you need sync over Tor, choose the all-Tor profile during setup.

Open People and choose which details to share on your personal card. Creating a card or changing its contents requires your password. Once saved, the card opens directly to a QR code while your wallet is unlocked. You can rotate the code in the ⋯ menu. The old code will stop accepting new requests.

**Back up your profile before switching to v2 contact cards.** Once you confirm the switch, 0.5.5 can no longer open that profile.

Compare six words with the other person over an independent channel. Check that the details you plan to use are verified. Chat supports Nostr and GlauxMail. To pay, choose Send and select a channel. Auto prefers Nostr, then a Grin address over Tor and finally GlauxMail. Check the status of any existing payment before trying again.

<a id="recovery"></a>
## I restored my wallet and see zero

1. Check your profile name or number and the network. One phone can hold several wallets.
2. In sync details, check whether the wallet has reached the selected tip and finished scanning for old coins. If the scan is still running, keep the wallet open and online.
3. If needed, select **Find coins**. An older unspent output can still be found even if it predates the bundled checkpoint.
4. Open **Outputs** and **All payments**. Some funds may be awaiting confirmations, maturing or reserved for a payment.

If the amount still looks wrong, keep your profile. Note the version, network, block height and scan status. Remove personal details, wallet addresses and IP addresses before sharing a screenshot or log. Keep your wallet files private.

<a id="payments"></a>
## Receive or send GRIN

| Method | Recipient | Sender |
| --- | --- | --- |
| Grin address | Open **Receive** and share the `grin1…` address or QR code. For automatic receipt, keep your wallet open and check Tor. | Open **Send**, paste the address and verify it with the recipient. |
| Contact | Exchange cards. To verify a contact, save both the Nostr key and Grin address. | Compare the six verification words through another channel, such as a call. If they differ, pause and check the details. |
| Manual | Open **Receive**, read the Slatepack text and return the response to the sender. | Share the payment text, get the response and finish **the same payment**. This also works if the recipient comes online later. |

Before signing, check the amount the recipient gets and the total leaving your wallet. For example, with a hypothetical 0.02 GRIN fee deducted from 1 GRIN, the recipient gets 0.98 GRIN. If the fee is on top of 1 GRIN, you spend 1.02 GRIN. Check the actual fee in the wallet.

## My connection dropped during payment

Open **All payments** and select the payment. A delivered message alone cannot tell you if the payment reached a block.

| What you see | What to do |
| --- | --- |
| Waiting for a reply | Check the delivery channel and continue the existing payment. A manual payment needs the recipient’s response. |
| Signed, no block yet | Let sync finish and check the payment again. Starting a new payment for the same amount could pay twice. |
| Block and confirmations shown | The payment is in the selected chain. The funds may take more blocks to become available. |

## What to keep separately

Recovery words let you search for unspent coins again. To restore messaging, back up your Nostr messaging key and export your address book with the conversations you need. Protect backups with a password. Before uninstalling, check that the copies are available on another device. Removing the app from a phone may erase local data.

New wallets enable classifieds. Publishing requires your action. A name on a listing does not establish identity. GlauxMail supports direct delivery. Funds on the exchange are held by the exchange while you trade.

### Listings

Open the board, create a listing and choose one of 40 icons. Photo uploads are disabled in 0.5.6. Before you republish an older listing with photos, the wallet warns that they will be removed from the listing. Copies may remain on external servers.

### Restore hidden authors

The crossed-out eye on a card hides all listings and public contact cards signed with the same author key. Saved contacts stay in your address book.

Open **Hidden authors** on the board or in the address book. On a phone, tap the crossed-out eye at the top of the board. The list is available even when the board is off. Find the author by title or shortened key and select **Unhide**. Listings return to the feed if they are still available. Old bookmarks stay removed.

### OrkoSwap

**OrkoSwap deposit addresses for other coins.** This feature is experimental. The response format was tested only against a simulated server. Independently check the coin, network and address in your exchange account before a transfer. Stop if they differ.

## Where data lives

| System | Place |
|---|---|
| Windows, installed | `%LOCALAPPDATA%\GrinSight\data` |
| Windows, portable | `data\` next to the program |
| Linux | `~/.local/share/grinsight` |
| macOS | `~/Library/Application Support/GrinSight` |
| Android | the app's own storage |

[Release checks](RELEASE-0.5.6.md#en) · [All documents](README.md)
