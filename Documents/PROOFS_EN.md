# How does GrinSight know my balance?

[First steps](HOW_IT_WORKS_EN.md) · [Math and assumptions](MATHEMATICS_EN.md) · [Run the checks](VERIFY_EN.md) · [Русский](PROOFS_RU.md)

**GrinSight 0.6.5T · Mainnet.** Your wallet gets chain data from the network, checks it on your device and uses your keys to find your coins. It calculates your balance locally.

## What if the archive is newer than the proof?

The wallet checks the archive and proof boundaries. It verifies outputs outside the covered range locally and requests missing data from peers. A checkpoint alone cannot establish the current balance.

## An example with two payments

Suppose you received 1 GRIN and then 2 GRIN. Each payment created a separate piece of value called an **output**. If you own both outputs and both are unspent and available, you have 3 GRIN before fees.

Now imagine restoring the wallet on a new phone. You have the keys but no local transaction history. To find those 3 GRIN again, the wallet has to answer three questions.

| Question | How the wallet answers it |
| --- | --- |
| Which outputs are still unspent? | It checks the state of the chain and applies subsequent blocks to see which outputs remain. |
| Which ones belong to me? | It uses your keys to try to read the hidden data in each relevant output on your device. |
| How much can I send now? | It accounts for confirmations, mining reward maturity, reservations and spending restrictions. If the 2 GRIN output is reserved, only 1 GRIN is available before fees. |

## Why the app comes with a proof

Each block has a compact summary called a **header**. It links to the previous block and commits to the chain data. Starting with the first header and checking millions of them on a new phone takes time.

Version 0.6.5T includes a **ZeroRisk** file for Mainnet. It contains a RISC Zero receipt and the data needed to continue checking headers from block **4,149,868**. The receipt lets your wallet verify the result of a particular program that checked header history. The release pins the program identifier and the starting point of the network.

> A flaw in RISC Zero 3.1.0 makes it possible to forge a receipt. The wallet accepts only the files built into the release, so a foreign receipt is refused. Until we move to the fixed version, the history up to block 4,149,868 rests on the release files and our separate recomputation, not on the receipt alone. [Details](RELEASE-0.6.2.md#en).

Two other proofs serve different purposes. Kernel history supplies the cumulative sum used to check the chain state. The range proof covers hidden amounts at a specific block and applies when the verified state matches. Your device still scans for outputs using your own keys.

The receipt cannot tell you your balance, today's chain height or whether a specific payment went through. It also does not prove the validity of every old transaction. Each question needs different evidence.

## What happens during sync

<details>
<summary>How the wallet calculates the available balance</summary>

```mermaid
flowchart TD
    A["ZeroRisk checkpoint"] --> C["Verified branch"]
    B["Headers from peers"] --> C
    C --> E["Unspent outputs"]
    D["Archive and new blocks"] --> E
    E --> F["Scan with your keys"]
    F --> G["Your outputs"]
    G --> H["Confirmations and reservations"]
    H --> I["Available balance"]
    C --> K["Chain freshness"]
    J["Tip and time checks"] --> K
    K --> L["Balance at the checked tip"]
    I --> L
```

</details>

1. **Headers.** The wallet checks each later header, including proof of work and difficulty. Among valid branches it compares total work. Counting blocks alone would not tell you which branch has more work.
2. **Network state.** Ordinary Grin nodes, or peers, send pieces of an archive. The wallet checks these pieces against values in a header it has already verified. A mismatch can reveal altered data. Missing pieces have to be requested again.
3. **Blocks.** The wallet applies changes after the archive and checks the result against the headers. The archive and the bundled proof can refer to different heights.
4. **Tip.** The wallet compares the tip across groups of connected peers. It can ask public Grin APIs if there is too little evidence. It checks time separately using NTS and HTTPS on a direct connection or HTTPS over Tor.
5. **Wallet.** The wallet checks whether it has processed the selected block. When restoring, also check that the scan for older outputs has finished.

An **anchor** stores the locally checked continuation of the header history. The wallet checks it again when you reopen the app. The network and the bundled proof can help rebuild an anchor. You still need your recovery words to regain access to your coins.

## How old coins are found

An output has a **range proof**. It lets someone check that the hidden amount falls within the permitted range. The output creator also embeds data that the right wallet can read using its keys. Checking the range and recognising an output are separate operations.

An output created **before block 4,149,868** can still be in the current state if it remains unspent. During discovery the wallet fetches the relevant parts of the proof tree and tries to read them locally. It supports the earlier Grin format for old outputs. Already spent outputs do not count towards today's balance.

Recovery words let you search for your coins again. Contact names, messages and a complete payment history need separate backups. [What to check if you see zero](HOW_IT_WORKS_EN.md#recovery).

## How to tell whether a payment went through

Open **All payments** and select the payment. Message delivery means the communication channel worked. A signature means the transaction was signed. To check inclusion, the wallet looks for the **transaction kernel**, a record identifying the transaction in the selected chain. Confirmations accumulate after inclusion. A change of branch can change the status.

## What you still rely on

- An authentic release, correct verification code and the cryptographic assumptions behind RISC Zero. You can check the receipt and inspect the pinned program ID. The 0.6.5T tag does not include a complete reproducible build from the zkVM guest source to that ID.
- Access to current data from independent sources. Missing confirmations can delay readiness.
- Keeping your recovery words safe. A checkpoint or payment proof cannot restore access to your coins.

[Check the point file](VERIFY_EN.md#point) · [Fetching older outputs](../Source/chain/fly-chain/src/old.rs) · [Recognising an output](../Source/paycore/keys/src/scan.rs) · [Grin data trees](https://docs.grin.mw/wiki/chain-state/merkle-mountain-range/)
