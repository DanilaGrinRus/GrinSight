# GrinSight 0.6.5T · Verification and assumptions

[Plain-language explanation](PROOFS_EN.md) · [Run the verifier](VERIFY_EN.md#point) · [All documents](README.md) · [Русский](MATHEMATICS_RU.md)

## What each check establishes in 0.6.5T

| Question | Evidence | Limit |
| --- | --- | --- |
| Where does the Mainnet history through block 4,149,868 come from? | A RISC Zero receipt binds the header verifier's result to the starting point. | You rely on the program and image ID selected for the release. The receipt contains no list of your coins. |
| Which branch has more work? | The wallet compares cumulative work across valid branches. | Peers may be behind. The wallet checks tip freshness and time separately. |
| Which outputs remain unspent? | The wallet checks archive data against roots in a header, then applies recent blocks. | Missing data can leave the check incomplete. |
| Which outputs belong to me? | The wallet tries to rewind each relevant range proof locally and checks what it recovered. | Recognising an output does not validate every historical transaction. |
| Did my payment reach a block? | The wallet looks for the transaction kernel in the selected chain and counts confirmations. | Signing or delivering a message alone cannot establish inclusion. |

The formulas and assumptions below apply to the published 0.6.5T release.

> A flaw in RISC Zero 3.1.0 makes it possible to forge a receipt. The wallet accepts only the files built into the release, so a foreign receipt is refused. Until we move to the fixed version, the history up to block 4,149,868 rests on the release files and our separate recomputation, not on the receipt alone. [Details](RELEASE-0.6.2.md#en).

Let $H_h$ denote the header at height $h$ and $S_h$ the chain state after that block. The header commits to outputs, range proofs and kernels through the corresponding tree roots. Write $\operatorname{work}(H_h)$ for the block work, $W_h = \sum_{i \le h} \operatorname{work}(H_i)$ for cumulative work and $r_h$ for the header tree (MMR) root in $H_h$.

## 1. Where the chain starts: the ZeroRisk receipt

To avoid checking millions of old headers again at first launch, the wallet verifies a RISC Zero receipt. The program identified by $I^\*$ processed $H_0,\ldots,H_s$ and produced $E_s$. This release uses $s=4{,}149{,}868$ on Mainnet. The bundled file including context is 250,350 bytes.

The receipt's journal is

$$
J = (\texttt{GRINR01},\; I^\*,\; G,\; E_s), \qquad E_s = \big(s,\; \operatorname{hash}(H_s),\; W_s,\; r_s,\; c_s\big),
$$

where $G$ is the same kind of end for the first Mainnet block and $c_s$ is the commitment to the context (section 2). The wallet accepts $E_s$ only if

$$
\operatorname{Verify}_{\text{RISC Zero}}(\text{receipt}, I^\*) \;\wedge\; J.\text{image} = I^\* \;\wedge\; J.G = G_{\text{Mainnet}},
$$

The [release code](../Source/chain/gpu-point/src/receipt.rs) pins the 32-byte identifier $I^\*$ and the 112-byte record $G_{\text{Mainnet}}$. The file cannot choose its own verification program or starting record.

Assuming a sound proof system, there is a sequence of headers from Mainnet genesis to $H_s$ that the program identified by $I^\*$ accepted. How thoroughly it checked linkage, difficulty, time, work and the header tree depends on that program. The v0.6.5T tag includes the [receipt verifier](../Source/chain/history-verify/README.md). The tag alone is insufficient to reproduce the guest program ID.

The receipt says nothing about freshness: that $H_s$ lies on the best chain today is checked by sections 3 and 4.

## 2. The context: where the wallet continues from

To check $H_{s+1}$ the difficulty rule needs the headers before it, and the MMR needs the peaks under $r_s$. Next to the receipt lies the context $\mathcal{C}$: up to 62 headers $H_{s-61}, \ldots, H_s$ and the MMR peaks. The wallet

1. rebuilds a verifier from $\mathcal{C}$ with the same consensus code as the check from the first block;
2. requires its tip to equal the end of the receipt:
$$
\operatorname{tip} = s,\quad \operatorname{hash}(\operatorname{tip}) = \operatorname{hash}(H_s),\quad W(\operatorname{tip}) = W_s,\quad \operatorname{root}(\text{peaks}) = r_s;
$$
3. recomputes the commitment
$$
c = \operatorname{Blake2b}\Big(\texttt{"GRIN history checkpoint v1"} \,\|\, H_s \,\|\, \big\Vert_{j} (t_j, \operatorname{work}_j, \text{scaling}_j, \text{secondary}_j) \,\|\, \text{peaks}\Big)
$$
over the timestamps, work and PoW fields of the window, and requires $c = c_s$.

So the difficulty window and the peaks the wallet continues from are bound to the same proof as $H_s$: they cannot be replaced without breaking $c_s$.

## 3. Headers after the point

From peers the wallet receives $H_{s+1}, \ldots, H_n$ and checks each with the node's own functions: the version for the height, the timestamp, proof of work, difficulty from the window, the commitment to the previous headers:

$$
\operatorname{ValidHeader}(H_i \mid H_{i-61}, \ldots, H_{i-1},\; \text{peaks}_{i-1}) = \text{true}.
$$

Branches are compared by total work, not by height; a branch replaces the end of the chain only when it carries strictly more work. Verified headers move the saved point (the "anchor") forward in batches of at most 64; at every restart every header after the receipt is checked again against the same receipt. A reorganisation deeper than the anchor is checked in steps and does not replace the live state until it passes sections 4–6.

## 4. Selecting the tip

The wallet compares the tip across groups of connected peers. It can ask public Grin APIs if there is too little evidence. It checks time separately using NTS and HTTPS on a direct connection or HTTPS over Tor.

$$
\operatorname{Selected}(H_n) = \operatorname{ValidChain}(H_s \ldots H_n) \;\wedge\; \operatorname{TipConfirmed}(H_n) \;\wedge\; \operatorname{TimeConfirmed}.
$$

Freshness evidence can delay readiness. Peers and APIs cannot override local checks.

## 5. State at the archive point

Nodes serve the state at the archive header $H_a$ ($a < n$) as PIBD segments. The wallet assembles the bitmap of unspent outputs and their identifiers and checks them against the roots in $H_a$:

$$
\operatorname{Root}(\widehat{S}_a) = \operatorname{root}(H_a).
$$

A peer can withhold data, forcing a retry. Under the hash function’s collision resistance assumption, a different set of outputs cannot pass the same root check.

When a profile requires the paired header and kernel proofs, the wallet also checks the global balance. It subtracts the commitment to total issuance from the sum of all unspent output commitments. This must equal the sum of kernel excesses adjusted for the total kernel offset. A mismatch blocks spending. [Implementation notes in Russian](../Source/docs/adr/ADR-054A-history-sums.ru.md).

## 6. From the archive point to the tip

Each block $B_i$ for $a < i \le n$ is applied to the state, and the result is compared with the next header:

$$
\widehat{S}_i = \operatorname{Apply}(\widehat{S}_{i-1}, B_i), \qquad \operatorname{Root}(\widehat{S}_i) = \operatorname{root}(H_i).
$$

Only a block that passed this check reaches the wallet process.

## 7. The wallet's outputs and the balance

The wallet finds its own outputs with its own keys; no server is asked:

$$
W_n = \{o \in \widehat{S}_n \mid \operatorname{OwnedByWallet}(o)\}, \qquad \operatorname{Spendable}_n = \sum_{\substack{o \in W_n \\ \operatorname{EligibleToSpend}(o,n)}} \operatorname{value}(o).
$$

To find older coins, the wallet reads segments of the range proof tree (MMR) covering 2,048 positions each and recognises its own outputs locally. It can skip segments with no unspent outputs. The public chain state determines which segments to request. Spendability depends on coinbase maturity, confirmations and reservations for pending payments.

## 8. Payment and confirmation

The equation below describes the amounts in an ordinary transfer, including change. Nodes check cryptographic commitments while the amounts remain hidden.

$$
\sum \operatorname{inputs} = \sum \operatorname{outputs} + \operatorname{fee}.
$$

The wallet signs the transaction and hands it to the chain process. A kernel in a block of the selected branch establishes inclusion. Spendability also depends on the confirmation threshold and other spending conditions. The equation above describes an ordinary payment in visible amounts. Grin verifies commitments to hidden amounts.

## 9. Rollback of the wallet itself

The wallet journal can be replaced by an older copy of itself. A small record outside the profile (the *guard*) remembers how far the journal has gone. If the journal is behind the guard, payments prepared before the copy was taken are blocked: the wallet no longer knows whether they were signed.

## The main chain and trust boundaries

$$
\boxed{\text{receipt} \;\to\; \text{context} \;\to\; \text{headers to the tip} \;\to\; \text{selected tip} \;\to\; \text{state} \;\to\; \text{balance and payment status}}
$$

Four assumptions matter here.

1. The pinned guest must implement the Grin header rules correctly.
2. The checks rely on the soundness of RISC Zero and a correct wallet implementation.
3. You must have an authentic release. [Check the package](VERIFY_EN.md).
4. Sources of freshness must be reachable and independent. Even a valid older chain cannot establish today’s tip.

Section 5 uses a compact state representation. The [archive collector](../Source/chain/state/src/archive.rs) gets the unspent bitmap and output identifiers, along with tree data for processing subsequent blocks. It does not replay every historical transaction. [Old coin discovery](../Source/chain/fly-chain/src/old.rs) fetches additional data separately.

## The earlier method: sampling by work (up to 0.5.1)

Up to and including 0.5.1 the history before the built-in point was confirmed by sampling: a tree of work sums was built over the headers, $m = 420$ headers were drawn from the seed $\sigma = \operatorname{Hash}(\text{network}, \operatorname{hash}(H_s), R, m)$ with probability proportional to their work, and each was checked. A forged share $f$ of the work escaped with probability about $(1-f)^m$; that was a guide, not a bound, and grinding the root $R$ for a convenient seed was not priced. 0.5.1G moved the start to the receipt, and 0.5.2 removed that path from the program. Its full description is in [the 0.5.1G version of this text](https://github.com/DanilaGrinRus/GrinSight/blob/v0.5.1G/Documents/MATHEMATICS_EN.md) and in [the RFC, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95).
