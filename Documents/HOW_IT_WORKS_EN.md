# First steps with GrinSight 0.6.9

[Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9) · [Check your download](VERIFY_EN.md) · [How your balance is calculated](PROOFS_EN.md) · [Русский](HOW_IT_WORKS_RU.md)

## A copy of contacts and history

**Let the wallet make it by itself.** Open Settings → Recovery → Transfer file, the tab “By itself”, and choose a folder. From then on the wallet renews the copy there when something has changed. Your recovery words open it. A folder of your cloud will do: the file is encrypted.

**Or save a file with a password of its own.** In the same window open “With a password”. Confirm the wallet password and choose a separate password for the `.gst` file. On Android, pick the place in the system file picker.

**Check.** In the same window choose a file. If the copy has a password of its own, enter it. The wallet tells you whether the copy can be read and belongs to this wallet.

**Restore.** On the new device choose to restore from words and say that you have a transfer file too. You need the words and the file, and the password if the copy has one. Contacts, messages, groups and past payments come back. The wallet finds your coins from the words. Do not use the old device with the same words alongside the new one.

**Important.** The file holds no recovery words and no spending keys. The board, the exchange and the GlauxMail key do not come back from it. Keep the file apart from the words and the password: whoever has both reads your messages.

## Where to start

**Already using the wallet on this device?** Keep the app data. The wallet downloads a new version and checks its signature when you press “Download the update”; install it over the existing one. For Windows portable, keep the `data` folder next to the program. Starting the program in an empty folder may look like a first launch.

| Your situation | What to do |
| --- | --- |
| This is your first Grin wallet | Create a wallet and choose a password. Right after that the wallet offers to write down the recovery words: there are 12, 18 or 24. Record them in order, away from the device. You can put it off, but until then the wallet takes no money. |
| You have the words for an existing wallet | Restore from your words: 12, 18 or 24. The wallet looks for old coins by itself, and you need not name the date it was made. Use Mainnet for real coins. Testnet is a separate network for testing. |
| You only remember the password | The password opens a local profile. Keep your app data and check which profile is selected before reinstalling anything. |

**Keep recovery words private.** Contact verification uses six different words. To receive a payment, share your address or use a delivery method below.

## Simple and detailed view

The new view shows what matters most. “More settings” opens the rare rows, “All details” in the network center opens the diagram, and a press on the amount shows the reserve and maturing coins. To see everything at once, choose Settings → Appearance → Detailed. The view turns no setting on or off.

## Connect to the network

Open **Network center → All details** and look at the diagram. Look at sync, address payments and Nostr separately. Each can use a different route.

- **Direct.** The peer or relay sees your IP address.
- **Tor.** The selected service uses Tor. The wallet looks for a way by itself and asks only if none opened.
- **Nostr.** Relays carry messages between contacts. Relay availability and chain readiness are checked separately.

Wait for **Verified**. On the first run the wallet downloads and checks network data. Your words and the bundled proof do not contain your current balance.

### Contact cards and channels

New wallets default to direct sync and direct Nostr. Peers and relays can see your IP, and so can the board and the exchange: you can turn each off in the network center. Tor starts in parallel for address payments and transaction broadcasts. If you need sync over Tor, choose the all-Tor profile during setup.

Open People and choose which details to share on your personal card. The password is asked only when you unlock the wallet. The card for a website or the board is under My contact card → A card for everyone. You can rotate the code in the ⋯ menu. The old code will stop accepting new requests.

To meet somebody, open People → Add and press Send my link, or Show a QR code in person when you meet. A name works too: turn on People can find me by name there, and a friend finds you. They press **Add** and appear in your contacts by themselves. Each person needs a link of their own: if somebody else comes by the same one, the wallet asks which of them is your person.

Version 0.5.5 does not open a profile with v2 cards.

To add a person, paste their contact card and press **Add**. You can write to them at once; the address for payments appears after they reply.

The wallet checks by itself that the key and the address belong to whoever answered your link. If you want to be sure, compare six words by phone or in person: People → the person → Compare six words. Chat supports Nostr and GlauxMail. To pay, press Send and choose the person: the wallet takes a channel by itself, and you can change it on the same screen. GlauxMail comes first, then Nostr and a Grin address over Tor. If the first way does not deliver, the wallet sends a copy of the same payment the second way: it cannot go through twice. GlauxMail needs two or three minutes after the start. Check the status of any existing payment before trying again.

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

Before confirming, check the amount the recipient gets and the total leaving your wallet. For example, with a hypothetical 0.02 GRIN fee deducted from 1 GRIN, the recipient gets 0.98 GRIN. If the fee is on top of 1 GRIN, you spend 1.02 GRIN. Check the actual fee in the wallet.

**How long a payment waits.** A payment to a contact over Nostr waits for the recipient for up to 7 days. Keep your own wallet open until the reply arrives: after closing or locking it the payment can no longer be confirmed, and you have to cancel it and send again.

**If the recipient or the relay will see your IP,** the window says so up to the last step. “Send this one over Tor” sends only this payment over Tor. It appears when the contact has an address and Tor is ready.

### Point of sale

Turn it on in Settings → Payments → For sellers → Turn on point of sale mode, then open Receive → Open the point of sale. Enter the amount and show the buyer the screen with the QR code. When a payment of exactly that amount arrives, press Accept: the buyer's wallet waits about 40 seconds for the answer. Hand over the goods once it says "Paid", which appears only after confirmations on the chain.

## My connection dropped during payment

Open **All payments** and select the payment. A delivered message alone cannot tell you if the payment reached a block.

| What you see | What to do |
| --- | --- |
| Waiting for a reply | Check the delivery channel and continue the existing payment. A manual payment needs the recipient’s response. |
| “On its way”, no block yet | Let sync finish and check the payment again. Starting a new payment for the same amount could pay twice. |
| “Almost done” or a number of confirmations | The payment is in the selected chain. The funds may take more blocks to become available. |

## What to keep separately

Recovery words let you search for unspent coins again. They do not bring back contacts, messages and history: choose a folder for the copy, as described above. Before uninstalling, check that the copies are available on another device. Removing the app from a phone may erase local data.

New wallets enable classifieds. Publishing requires your action. A name on a listing does not establish identity. GlauxMail is on from the start and delivers over I2P, without relays. Funds on the exchange are held by the exchange while you trade.

### Listings

Open the board, create a listing and choose one of 40 icons. Photo uploads are disabled in 0.6.9. Before you republish an older listing with photos, the wallet warns that they will be removed from the listing. Copies may remain on external servers.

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
| Linux, unpacked `.tar.gz` | `usr/lib/grinsight-wallet/data` inside the unpacked folder: do not delete it when updating |
| macOS | `~/Library/Application Support/GrinSight` |
| Android | the app's own storage |

[Release checks](RELEASE-0.6.9.md#en) · [All documents](README.md)
